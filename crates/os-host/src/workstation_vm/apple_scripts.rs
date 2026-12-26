//! Controlled initialization scripts, rootfs snapshot capture/restore scripts, and
//! `apple/container create` argument builder for [`super::substrate_apple::AppleContainerSubstrate`].

use std::path::Path;

use anyhow::{Context, Result, ensure};

use super::substrate::VmLaunchSpec;
use super::substrate_linux::LIBKRUN_GUEST_AGENT_LOOP_SH;

/// Unprivileged non-root UID/GID (`nobody:nogroup`) used for all post-init guest workloads so
/// untrusted guest code can never overwrite root-owned `/bin/sh`, `/usr/bin/tar`, or `setpriv`
/// and regain `CAP_SYS_ADMIN` / `CAP_DAC_READ_SEARCH` on the next stop, snapshot, or reboot.
pub(crate) const APPLE_GUEST_UID: u32 = 65534;
pub(crate) const APPLE_GUEST_GID: u32 = 65534;

/// Minimal capabilities granted strictly for PID 1 controlled initialization (restoring
/// non-root ownership/permissions from `rootfs-overlay.tar`, Host-controlled read-only archive
/// capture of `_apt`-owned directories, switching to unprivileged UID/GID, and dropping the
/// bounding set via `CAP_SETPCAP`). All capabilities and UID 0 are permanently dropped +
/// `NoNewPrivs=1` before any user/agent workload runs.
const APPLE_CONTROLLED_INIT_CAPS: &[&str] = &[
    "CAP_CHOWN",
    "CAP_FOWNER",
    "CAP_DAC_OVERRIDE",
    "CAP_DAC_READ_SEARCH",
    "CAP_SETPCAP",
    "CAP_SETUID",
    "CAP_SETGID",
];

/// Host-controlled complete persistent rootfs capture script streamed to Host stdout into a
/// staged archive.
///
/// Captures the entire root filesystem (`--one-file-system -cpf - .`) so installed packages keep
/// both their `/var/lib/dpkg` metadata AND their `/usr/bin`, `/usr/lib`, `/bin`, `/etc`, `/opt`,
/// and `/usr/local` payloads across snapshot rollback and container reconfiguration, while
/// excluding runtime virtual filesystems (`/proc`, `/sys`, `/dev`, `/run`, `/tmp`), runtime
/// `/etc` bind-mounts, `/opt/alan`, and separately managed Alan/projection mounts. Uses
/// `--numeric-owner` and narrows to `CAP_DAC_READ_SEARCH` + `NoNewPrivs` via `setpriv` when
/// available.
pub(crate) const APPLE_CAPTURE_OVERLAY_SH: &str = r#"set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
sync
set -- -C / --one-file-system --numeric-owner \
    --exclude=./proc \
    --exclude=./sys \
    --exclude=./dev \
    --exclude=./run \
    --exclude=./tmp \
    --exclude=./mnt \
    --exclude=./agent \
    --exclude=./personal \
    --exclude=./opt/alan \
    --exclude=./var/lib/alan-cache \
    --exclude=./var/lib/alan-browser-profile \
    --exclude=./var/lib/alan-rootfs \
    --exclude=./var/lib/alan-disk \
    --exclude=./etc/resolv.conf \
    --exclude=./etc/hosts \
    --exclude=./etc/hostname \
    --exclude=./etc/mtab \
    -cpf - .
if command -v setpriv >/dev/null 2>&1; then
    exec setpriv --bounding-set=-all,+dac_read_search --inh-caps=-all --ambient-caps=-all --no-new-privs -- tar "$@"
fi
exec tar "$@"
"#;

/// Shared POSIX shell helper defining `restore_rootfs <overlay_dir> <target_root>`.
///
/// Reconciles `<target_root>` against the archived manifest BEFORE extracting:
/// - Prunes unarchived base-image files, symlinks, and empty directories bottom-up so deletions
///   are never resurrected.
/// - Reconciles conflicting path types before extraction (removing a populated base directory
///   when the archive replaces it with a symlink or regular file, and unlinking a base symlink or
///   regular file when the archive replaces it with a directory) while preserving all runtime
///   virtual filesystems, `/etc/{resolv.conf,hosts,hostname,mtab}`, `/opt/alan`, and separately
///   managed Alan/projection mounts via `find -xdev ... -prune`.
/// - Extracts `<overlay_dir>/rootfs-overlay.tar` via default tar extraction (`tar --numeric-owner
///   -xpf`), which preserves matching directories and replaces existing regular files onto fresh
///   inodes via unlink + `O_CREAT|O_EXCL` without in-place `O_TRUNC` / `ETXTBSY`.
pub(crate) const APPLE_RESTORE_ROOTFS_FN_SH: &str = r#"restore_rootfs() {
    overlay_dir="$1"
    target_root="$2"
    archive="$overlay_dir/rootfs-overlay.tar"
    [ -f "$overlay_dir/.restore-pending" ] || return 0
    [ -f "$archive" ] || return 0
    (
        cd "$target_root"
        tmp_dir=$(mktemp -d "${TMPDIR:-/tmp}/alan-rootfs-restore.XXXXXX")
        trap 'rm -rf "$tmp_dir"' EXIT
        tar --quoting-style=literal -tf "$archive" > "$tmp_dir/manifest" 2>/dev/null \
            || tar -tf "$archive" > "$tmp_dir/manifest"
        find . -xdev \
            \( -path ./proc -o -path ./sys -o -path ./dev -o -path ./run -o -path ./tmp \
               -o -path ./mnt -o -path ./agent -o -path ./personal -o -path ./opt/alan \
               -o -path ./var/lib/alan-cache -o -path ./var/lib/alan-browser-profile \
               -o -path ./var/lib/alan-rootfs -o -path ./var/lib/alan-disk \
               -o -path ./etc/resolv.conf -o -path ./etc/hosts -o -path ./etc/hostname \
               -o -path ./etc/mtab \) -prune \
            -o -print > "$tmp_dir/current"
        awk 'NR==FNR {
                raw=$0; is_dir=(raw ~ /\/$/)
                p=raw; sub(/\/+$/, "", p); if (p == "") p="."
                if (p != "." && p !~ /^\.\//) p="./" p
                ok[p]=1; if (is_dir || p == ".") dir_ok[p]=1
                a=p
                while (sub(/\/[^\/]+$/, "", a) && a != "") { ok[a]=1; dir_ok[a]=1 }
                next
            }
            {
                p=$0; sub(/\/+$/, "", p); if (p == "") p="."
                if (p == ".") next
                if (!(p in ok)) { act[++n]="A " p }
                else if (p in dir_ok) { act[++n]="D " p }
                else { act[++n]="N " p }
            }
            END { for (i=n; i>=1; i--) print act[i] }' \
            "$tmp_dir/manifest" "$tmp_dir/current" > "$tmp_dir/actions"
        while IFS= read -r line; do
            kind="${line%% *}"
            p="${line#* }"
            case "$kind" in
                A)
                    if [ -L "$p" ] || [ ! -d "$p" ]; then
                        rm -f -- "$p"
                    else
                        rmdir -- "$p" 2>/dev/null || true
                    fi
                    ;;
                D)
                    if [ -L "$p" ] || [ ! -d "$p" ]; then
                        rm -f -- "$p"
                    fi
                    ;;
                N)
                    if [ ! -L "$p" ] && [ -d "$p" ]; then
                        rmdir -- "$p"
                    fi
                    ;;
            esac
        done < "$tmp_dir/actions"
    )
    tar --numeric-owner -xpf "$archive" -C "$target_root"
    sync
}
"#;

/// Shared POSIX shell helper defining `migrate_writable_volume <vol> <uid> <gid>`.
///
/// Pre-upgrade Apple Workstation volumes contain root-owned (`0:0`) directories and files with
/// ordinary `0755`/`0644` permissions that become unwritable after dropping to unprivileged
/// `APPLE_GUEST_UID`/`APPLE_GUEST_GID`. Before privilege drop, this helper:
/// 1. Recursively transfers ownership with `chown -h` (never following symlinks, staying within
///    one filesystem via `-xdev`) for every entry not already owned by `<uid>:<gid>`.
/// 2. Verifies effective writability as `<uid>:<gid>` and checks whether any non-symlink
///    directory or regular file still has a different owner (e.g., VirtioFS mounts where guest
///    `chown` is ignored or mapped to the host UID). Only in that fallback case does it relax
///    permissions recursively on non-symlink directories (`a+rwx` / `a+rx`) and regular files
///    (`a+rw` / `a+r`), preserving symlink targets untouched and keeping read-only files read-only.
pub(crate) const APPLE_MIGRATE_VOLUMES_FN_SH: &str = r#"migrate_writable_volume() {
    vol="$1"
    uid="$2"
    gid="$3"
    [ -d "$vol" ] || return 0
    [ ! -L "$vol" ] || return 0
    chown -h "$uid:$gid" "$vol" 2>/dev/null || true
    find "$vol" -xdev \( ! -user "$uid" -o ! -group "$gid" \) -exec chown -h "$uid:$gid" {} + 2>/dev/null || true
    need_chmod=0
    if ! setpriv --reuid="$uid" --regid="$gid" --clear-groups -- test -w "$vol" 2>/dev/null; then
        need_chmod=1
    elif [ -n "$(find "$vol" -xdev \( -type d -o -type f \) \( ! -user "$uid" -o ! -group "$gid" \) -print 2>/dev/null | head -n 1)" ]; then
        need_chmod=1
    fi
    if [ "$need_chmod" -eq 1 ]; then
        chmod a+rwx "$vol" 2>/dev/null || true
        find "$vol" -xdev -type d -perm -0200 ! -perm -0002 -exec chmod a+rwx {} + 2>/dev/null || true
        find "$vol" -xdev -type d ! -perm -0005 -exec chmod a+rx {} + 2>/dev/null || true
        find "$vol" -xdev -type f -perm -0200 ! -perm -0002 -exec chmod a+rw {} + 2>/dev/null || true
        find "$vol" -xdev -type f -perm -0100 ! -perm -0001 -exec chmod a+rx {} + 2>/dev/null || true
        find "$vol" -xdev -type f ! -perm -0004 -exec chmod a+r {} + 2>/dev/null || true
    fi
}
"#;

/// Controlled PID 1 initialization phase run before dropping UID 0 and capabilities (without Host projection).
pub(crate) fn apple_controlled_init_no_proj_sh() -> String {
    format!(
        "set -eu\n\
         PATH=/usr/sbin:/usr/bin:/sbin:/bin\n\
         export PATH\n\
         {APPLE_RESTORE_ROOTFS_FN_SH}\
         {APPLE_MIGRATE_VOLUMES_FN_SH}\
         restore_rootfs /var/lib/alan-rootfs /\n\
         for d in /personal /var/lib/alan-cache /var/lib/alan-browser-profile; do\n\
             migrate_writable_volume \"$d\" {uid} {gid}\n\
         done\n\
         chmod 1777 /tmp 2>/dev/null || true\n\
         HOME=/personal\n\
         export HOME\n\
         exec setpriv --reuid={uid} --regid={gid} --clear-groups --bounding-set=-all --inh-caps=-all --ambient-caps=-all --no-new-privs -- /bin/sh -c \"$1\"\n",
        uid = APPLE_GUEST_UID,
        gid = APPLE_GUEST_GID,
    )
}

/// Controlled PID 1 initialization phase run before dropping UID 0 and capabilities (with Host projection).
///
/// Spawns a bounded one-shot mount helper under the same unprivileged `APPLE_GUEST_UID`/`APPLE_GUEST_GID`
/// (matching Linux FUSE `SessionACL::Owner` on `/mnt`) holding only `CAP_SYS_ADMIN` so it can
/// bind-mount full-POSIX VirtioFS `/personal` onto `/mnt/personal` as soon as `alan-guest-mount`
/// mounts `/mnt`, and immediately exits before the capability-free workload shell emits readiness.
pub(crate) fn apple_controlled_init_with_proj_sh() -> String {
    format!(
        "set -eu\n\
         PATH=/usr/sbin:/usr/bin:/sbin:/bin\n\
         export PATH\n\
         {APPLE_RESTORE_ROOTFS_FN_SH}\
         {APPLE_MIGRATE_VOLUMES_FN_SH}\
         restore_rootfs /var/lib/alan-rootfs /\n\
         mkdir -p /run/alan /mnt /agent/self\n\
         chown {uid}:{gid} /run/alan /mnt /agent/self 2>/dev/null || true\n\
         for d in /personal /var/lib/alan-cache /var/lib/alan-browser-profile; do\n\
             migrate_writable_volume \"$d\" {uid} {gid}\n\
         done\n\
         chmod 0666 /dev/fuse 2>/dev/null || true\n\
         chmod 1777 /tmp 2>/dev/null || true\n\
         HOME=/personal\n\
         export HOME\n\
         setpriv --reuid={uid} --regid={gid} --clear-groups --bounding-set=-all,+sys_admin --inh-caps=-all,+sys_admin --ambient-caps=-all,+sys_admin -- /bin/sh -c 'i=0; while [ \"$i\" -lt 200 ]; do if grep -q \"^[^ ]* /mnt fuse\" /proc/mounts 2>/dev/null && [ -d /mnt/personal ] && [ ! /mnt/personal -ef /personal ]; then if mount --bind /personal /mnt/personal 2>/dev/null; then exit 0; fi; fi; sleep 0.1; i=$((i + 1)); done; exit 1' &\n\
         ALAN_MOUNT_HELPER_PID=$!\n\
         export ALAN_MOUNT_HELPER_PID\n\
         exec setpriv --reuid={uid} --regid={gid} --clear-groups --bounding-set=-all,+sys_admin,+setpcap --inh-caps=-all,+sys_admin,+setpcap --ambient-caps=-all,+sys_admin,+setpcap -- /opt/alan/mount \"$1\"\n",
        uid = APPLE_GUEST_UID,
        gid = APPLE_GUEST_GID,
    )
}

/// Build the post-privilege-drop inner workload script executed after controlled initialization.
///
/// Fails closed if `CapEff`, `CapPrm`, or `CapBnd` is non-zero, `NoNewPrivs` is not `1`, or any
/// real/effective/saved/fs UID or GID is `0` before emitting `alan-workstation-ready` and entering
/// the shared byte-length framed execution loop.
pub(crate) fn build_apple_capability_free_loop_script(
    projection_mount_point: Option<&str>,
) -> Result<String> {
    let mut script = String::from(
        "set -u\n\
         status_file=\"${ALAN_PROC_STATUS_FILE:-/proc/self/status}\"\n\
         grep -q '^CapEff:[[:space:]]*0*$' \"$status_file\" || { echo 'workstation capability drop failed: CapEff non-zero' >&2; exit 111; }\n\
         grep -q '^CapPrm:[[:space:]]*0*$' \"$status_file\" || { echo 'workstation capability drop failed: CapPrm non-zero' >&2; exit 111; }\n\
         grep -q '^CapBnd:[[:space:]]*0*$' \"$status_file\" || { echo 'workstation capability drop failed: CapBnd non-zero' >&2; exit 111; }\n\
         grep -q '^NoNewPrivs:[[:space:]]*1$' \"$status_file\" || { echo 'workstation capability drop failed: NoNewPrivs unset' >&2; exit 111; }\n\
         awk '/^Uid:/ { ok = (NF >= 5 && $2+0 > 0 && $3+0 > 0 && $4+0 > 0 && $5+0 > 0) } END { exit ok ? 0 : 1 }' \"$status_file\" || { echo 'workstation privilege drop failed: running as uid 0' >&2; exit 111; }\n\
         awk '/^Gid:/ { ok = (NF >= 5 && $2+0 > 0 && $3+0 > 0 && $4+0 > 0 && $5+0 > 0) } END { exit ok ? 0 : 1 }' \"$status_file\" || { echo 'workstation privilege drop failed: running as gid 0' >&2; exit 111; }\n\
         test -d \"${ALAN_GUEST_WORKDIR:-/personal}\" || { echo 'missing /personal volume' >&2; exit 112; }\n\
         test -d \"${ALAN_GUEST_MNT_PERSONAL:-/mnt/personal}\" || { echo 'missing /mnt/personal volume' >&2; exit 112; }\n",
    );
    if let Some(mount_point) = projection_mount_point {
        ensure!(
            mount_point.starts_with('/')
                && !mount_point.contains(['\'', '"', '$', '`', '\n', '\r', '\0']),
            "invalid Apple container projection mount point `{mount_point}`"
        );
        script.push_str(&format!(
            "test -d '{mount_point}' || {{ echo 'missing projection mount' >&2; exit 113; }}\n"
        ));
    }
    script.push_str(LIBKRUN_GUEST_AGENT_LOOP_SH);
    Ok(script)
}

/// Construct deterministic `apple/container create ...` arguments enforcing controlled-init
/// rootfs restoration before dropping all capabilities and mounting `/var/lib/alan-rootfs`
/// read-only so guest workloads cannot tamper with snapshot metadata or overlay archives.
pub(crate) fn build_apple_create_args(
    spec: &VmLaunchSpec,
    image: &str,
    helper_dir: Option<&Path>,
) -> Result<Vec<String>> {
    fn path_str<'a>(p: &'a Path, label: &str) -> Result<&'a str> {
        let s = p
            .to_str()
            .with_context(|| format!("invalid workstation {label} path"))?;
        ensure!(
            !s.contains([':', ',']),
            "unsupported colon or comma in workstation {label} path"
        );
        Ok(s)
    }

    let personal_dir = path_str(&spec.personal_dir, "personal directory")?;
    let cache_dir = path_str(&spec.cache_dir, "cache directory")?;
    let browser_dir = path_str(&spec.browser_profile_dir, "browser profile directory")?;
    let rootfs_dir = path_str(&spec.rootfs_dir, "rootfs directory")?;
    let image_parent = spec
        .disk_image_path
        .parent()
        .context("invalid workstation disk image directory")?;
    let image_dir = path_str(image_parent, "disk image directory")?;

    let mut args: Vec<String> = [
        "create",
        "--name",
        spec.vm_id.as_str(),
        "--interactive",
        "--cpus",
        &spec.cpus.to_string(),
        "--memory",
        &format!("{}M", spec.memory_mib),
        "--cap-drop",
        "ALL",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    for cap in APPLE_CONTROLLED_INIT_CAPS {
        args.extend(["--cap-add".into(), (*cap).into()]);
    }
    args.extend([
        "--volume".into(),
        format!("{personal_dir}:/personal"),
        "--volume".into(),
        format!("{cache_dir}:/var/lib/alan-cache"),
        "--volume".into(),
        format!("{browser_dir}:/var/lib/alan-browser-profile"),
        "--mount".into(),
        format!("type=bind,source={rootfs_dir},target=/var/lib/alan-rootfs,readonly"),
        "--volume".into(),
        format!("{image_dir}:/var/lib/alan-disk"),
        "--workdir".into(),
        "/personal".into(),
    ]);
    if !spec.network_enabled {
        args.extend(["--network".into(), "none".into(), "--no-dns".into()]);
    }

    let proj_mount = spec
        .projection_ap_socket
        .as_ref()
        .and(spec.projection_mount_point.as_deref());
    let inner_loop = build_apple_capability_free_loop_script(proj_mount)?;

    let init_script = if let Some(ap_sock) = &spec.projection_ap_socket {
        let dir = helper_dir
            .and_then(Path::to_str)
            .context("invalid Apple guest helper directory path")?;
        let sock_str = ap_sock
            .to_str()
            .context("invalid Apple projection socket path")?;
        ensure!(
            !dir.contains([':', ',']) && !sock_str.contains([':', ',']),
            "unsupported colon or comma in workstation projection path"
        );
        // When Host projection is active, `alan-guest-mount` mounts Guest FUSE over `/mnt`
        // exposing both `/mnt/personal` (RW) and the guarded Host projection (RO).
        args.extend([
            "--cap-add".into(),
            "CAP_SYS_ADMIN".into(),
            "--mount".into(),
            format!("type=bind,source={dir},target=/opt/alan,readonly"),
            "--publish-socket".into(),
            format!("{sock_str}:/run/alan/ap.sock"),
        ]);
        apple_controlled_init_with_proj_sh()
    } else {
        // Without Guest FUSE over `/mnt`, bind `personal_dir` directly at `/mnt/personal` too
        // so absolute namespace paths (`/mnt/personal/...`) resolve inside shell commands.
        args.extend(["--volume".into(), format!("{personal_dir}:/mnt/personal")]);
        apple_controlled_init_no_proj_sh()
    };
    args.extend([
        "--entrypoint".into(),
        "/bin/sh".into(),
        image.into(),
        "-c".into(),
        init_script,
        "alan-init".into(),
        inner_loop,
    ]);

    Ok(args)
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::process::Command;

    use super::*;

    #[test]
    fn migrate_writable_volume_recursively_migrates_populated_pre_upgrade_volume_and_protects_symlinks()
     {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let outside = dir.path().join("outside-secret");
        fs::write(&outside, "root-secret\n").unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o600)).unwrap();

        // Populate a pre-upgrade volume tree with 0755/0700 nested dirs, 0644/0600 writable files,
        // an executable script, a read-only 0400 file, and a symlink escaping outside the volume.
        let vol = dir.path().join("personal");
        let project = vol.join("project");
        let priv_dir = vol.join("browser-profile/Default");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&priv_dir).unwrap();
        let readme = project.join("README.md");
        let cookies = priv_dir.join("Cookies");
        let script = project.join("run.sh");
        let owner_exec = project.join("owner-only.sh");
        let ro_exec = project.join("readonly-exec.sh");
        let ro_obj = project.join("git-obj");
        fs::write(&readme, "existing project\n").unwrap();
        fs::write(&cookies, "profile-data\n").unwrap();
        fs::write(&script, "#!/bin/sh\necho ok\n").unwrap();
        fs::write(&owner_exec, "#!/bin/sh\necho owner\n").unwrap();
        fs::write(&ro_exec, "#!/bin/sh\necho ro\n").unwrap();
        fs::write(&ro_obj, "immutable-object\n").unwrap();
        std::os::unix::fs::symlink(&outside, vol.join("escape-link")).unwrap();

        fs::set_permissions(&vol, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&project, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&priv_dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&readme, fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(&cookies, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&owner_exec, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&ro_exec, fs::Permissions::from_mode(0o500)).unwrap();
        fs::set_permissions(&ro_obj, fs::Permissions::from_mode(0o400)).unwrap();

        // Mock `chown` + `setpriv` to exercise BOTH:
        // (1) Chown-capable volume: verifies `chown -h` is invoked recursively on top-level +
        //     nested dirs/files/symlink without dereferencing symlink targets.
        // (2) Fixed-UID VirtioFS fallback (chown rejected): verifies recursive non-symlink chmod
        //     makes nested 0755/0700 dirs and 0644/0600/0755 files writable while preserving
        //     read-only 0400->0444 semantics and NEVER touching the symlink target outside.
        let mock_bin = dir.path().join("mock-bin");
        fs::create_dir_all(&mock_bin).unwrap();
        let chown_log = dir.path().join("chown.log");
        let mock_chown = mock_bin.join("chown");
        fs::write(
            &mock_chown,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 1\n",
                chown_log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&mock_chown, fs::Permissions::from_mode(0o755)).unwrap();

        let mock_setpriv = mock_bin.join("setpriv");
        // Simulate unprivileged guest `test -w` returning false when chown could not transfer UID.
        fs::write(&mock_setpriv, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&mock_setpriv, fs::Permissions::from_mode(0o755)).unwrap();

        let run_script = format!(
            "set -eu\nPATH='{mock}:/usr/sbin:/usr/bin:/sbin:/bin'\nexport PATH\n{migrate_fn}\nmigrate_writable_volume '{vol}' {uid} {gid}\n",
            mock = mock_bin.display(),
            migrate_fn = APPLE_MIGRATE_VOLUMES_FN_SH,
            vol = vol.display(),
            uid = APPLE_GUEST_UID,
            gid = APPLE_GUEST_GID,
        );
        let status = Command::new("/bin/sh")
            .args(["-c", &run_script])
            .status()
            .unwrap();
        assert!(status.success(), "migrate_writable_volume failed");

        // 1. Non-dereferencing `chown -h` attempted on volume and nested pre-upgrade entries.
        let logged = fs::read_to_string(&chown_log).unwrap();
        assert!(logged.contains("-h 65534:65534"), "chown log: {logged}");
        assert!(logged.contains("README.md"), "must migrate nested files");
        assert!(
            logged.contains("Cookies"),
            "must migrate nested profile files"
        );

        // 2. Fallback chmod made top-level + nested dirs/files writable for unprivileged UID,
        //    preserved executable bit, made read-only file readable without making it writable,
        //    and left symlink target outside volume strictly untouched at 0600.
        assert_eq!(fs::metadata(&vol).unwrap().mode() & 0o777, 0o777);
        assert_eq!(fs::metadata(&project).unwrap().mode() & 0o777, 0o777);
        assert_eq!(fs::metadata(&priv_dir).unwrap().mode() & 0o777, 0o777);
        assert_eq!(fs::metadata(&readme).unwrap().mode() & 0o777, 0o666);
        assert_eq!(fs::metadata(&cookies).unwrap().mode() & 0o777, 0o666);
        assert_eq!(fs::metadata(&script).unwrap().mode() & 0o777, 0o777);
        assert_eq!(
            fs::metadata(&owner_exec).unwrap().mode() & 0o777,
            0o777,
            "owner-only 0700 executable must retain execute access for workload UID"
        );
        assert_eq!(
            fs::metadata(&ro_exec).unwrap().mode() & 0o777,
            0o555,
            "read-only 0500 executable must become 0555 without becoming writable"
        );
        assert_eq!(fs::metadata(&ro_obj).unwrap().mode() & 0o777, 0o444);
        assert_eq!(
            fs::metadata(&outside).unwrap().mode() & 0o777,
            0o600,
            "symlink target outside volume must NEVER be modified"
        );

        // 3. When files already match target UID/GID (simulating successful chown), modes stay intact!
        let vol2 = dir.path().join("already-owned");
        fs::create_dir_all(vol2.join("sub")).unwrap();
        let kept_file = vol2.join("sub/data.txt");
        fs::write(&kept_file, "owned\n").unwrap();
        fs::set_permissions(&vol2, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&kept_file, fs::Permissions::from_mode(0o644)).unwrap();
        let cur_uid = fs::metadata(&vol2).unwrap().uid();
        let cur_gid = fs::metadata(&vol2).unwrap().gid();
        fs::write(&mock_setpriv, "#!/bin/sh\nexit 0\n").unwrap();
        let run_script2 = format!(
            "set -eu\nPATH='{mock}:/usr/sbin:/usr/bin:/sbin:/bin'\nexport PATH\n{migrate_fn}\nmigrate_writable_volume '{vol}' {uid} {gid}\n",
            mock = mock_bin.display(),
            migrate_fn = APPLE_MIGRATE_VOLUMES_FN_SH,
            vol = vol2.display(),
            uid = cur_uid,
            gid = cur_gid,
        );
        let status2 = Command::new("/bin/sh")
            .args(["-c", &run_script2])
            .status()
            .unwrap();
        assert!(status2.success());
        assert_eq!(
            fs::metadata(&kept_file).unwrap().mode() & 0o777,
            0o644,
            "owned volume must preserve 0644 modes without widening to 0666"
        );
    }

    #[test]
    fn both_controlled_init_variants_invoke_recursive_volume_migration() {
        for script in [
            apple_controlled_init_no_proj_sh(),
            apple_controlled_init_with_proj_sh(),
        ] {
            assert!(script.contains("migrate_writable_volume()"));
            assert!(script.contains("migrate_writable_volume \"$d\" 65534 65534"));
        }
    }
}
