import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const deployDir = path.join(repoRoot, 'deploy', 'alan-os');
const assembleScript = path.join(deployDir, 'assemble-alan-os.sh');
const verifyScript = path.join(deployDir, 'verify-host.sh');
const verifyBootcScript = path.join(deployDir, 'verify-bootc-update-rollback.sh');
const enrollScript = path.join(
  deployDir,
  'rootfs',
  'usr',
  'libexec',
  'alan-os',
  'enroll-disk-and-creds.sh',
);
const initWorkstationScript = path.join(
  deployDir,
  'rootfs',
  'usr',
  'libexec',
  'alan-os',
  'init-workstation-config.sh',
);
const waitSysfsScript = path.join(
  deployDir,
  'rootfs',
  'usr',
  'libexec',
  'alan-os',
  'wait-for-sysfs-ready.sh',
);
const withCredEnvScript = path.join(
  deployDir,
  'rootfs',
  'usr',
  'libexec',
  'alan-os',
  'with-credential-env.sh',
);
const startSessionScript = path.join(
  deployDir,
  'rootfs',
  'usr',
  'libexec',
  'alan-os',
  'start-session.sh',
);
const profileCredScript = path.join(
  deployDir,
  'rootfs',
  'etc',
  'profile.d',
  'alan-os-credentials.sh',
);
const containerfilePath = path.join(deployDir, 'Containerfile');

function readText(relPath) {
  return fs.readFileSync(path.join(deployDir, relPath), 'utf8');
}

function parseManifest(relPath) {
  return readText(relPath)
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith('#'));
}

function makeTmpDir(t, prefix) {
  const dir = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), prefix));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function makeFakeBin(dir, name, body) {
  const binPath = path.join(dir, name);
  fs.writeFileSync(binPath, body, { mode: 0o755 });
  return binPath;
}

function makeMockAlanDoctor(dir, name, { backendId, trustLevel, encrypted = true, shared = false }) {
  const payload = JSON.stringify({
    healthy: true,
    environment: {
      credential_backend: {
        backend_id: backendId,
        trust_level: trustLevel,
        disclosure: 'mock disclosure',
        encrypted_at_rest: encrypted,
        shared_with_same_uid_session: shared,
      },
    },
  });
  return makeFakeBin(
    dir,
    name,
    `#!/usr/bin/env bash
set -euo pipefail
if [[ "\${1:-}" == "doctor" && "\${2:-}" == "--json" ]]; then
  printf '%s\\n' ${JSON.stringify(payload)}
  exit 0
fi
printf 'mock alan: %s\\n' "$*"
`,
  );
}

function runBash(scriptPath, args, extraEnv = {}) {
  return spawnSync('bash', [scriptPath, ...args], {
    cwd: repoRoot,
    env: { ...process.env, ...extraEnv },
    encoding: 'utf8',
  });
}

function findFilesNamed(rootDir, targetName) {
  const hits = [];
  function walk(dir) {
    if (!fs.existsSync(dir)) return;
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.name === targetName) hits.push(full);
      if (entry.isDirectory() && !entry.isSymbolicLink()) walk(full);
    }
  }
  walk(rootDir);
  return hits;
}

test('all AlanOS bash scripts pass bash -n and have executable permissions', () => {
  for (const script of [
    assembleScript,
    verifyScript,
    verifyBootcScript,
    enrollScript,
    initWorkstationScript,
    waitSysfsScript,
    withCredEnvScript,
    startSessionScript,
  ]) {
    const stat = fs.statSync(script);
    assert.notEqual(stat.mode & 0o111, 0, `${script} must be executable`);
    const content = fs.readFileSync(script, 'utf8');
    assert.ok(content.startsWith('#!/usr/bin/env bash\n'), `${script} must use env bash shebang`);
    assert.match(content, /^set -euo pipefail$/m, `${script} must enable set -euo pipefail`);

    const syntax = spawnSync('bash', ['-n', script], { encoding: 'utf8' });
    assert.equal(syntax.status, 0, `bash -n failed for ${script}:\n${syntax.stderr}`);
  }
  const shSyntax = spawnSync('sh', ['-n', profileCredScript], { encoding: 'utf8' });
  assert.equal(shSyntax.status, 0, `sh -n failed for ${profileCredScript}:\n${shSyntax.stderr}`);
});

test('SSOT manifests, Containerfile stages, systemd units, niri config, and workstation defaults satisfy ADR-0076 invariants', () => {
  const wsPkgs = parseManifest('packages/workstation.txt');
  const desktopPkgs = parseManifest('packages/desktop.txt');

  for (const required of [
    'btrfs-progs',
    'cryptsetup',
    'libkrun',
    'libkrunfw',
    'qemu-kvm-core',
    'podman',
    'bubblewrap',
    'NetworkManager',
    'upower',
    'power-profiles-daemon',
    'pipewire',
    'wireplumber',
  ]) {
    assert.ok(wsPkgs.includes(required), `workstation.txt missing required package: ${required}`);
  }

  for (const required of [
    'greetd',
    'tuigreet',
    'niri',
    'libseat',
    'libinput',
    'libdrm',
    'mesa-libgbm',
    'mesa-libEGL',
    'pixman',
    'gtk4',
    'wl-clipboard',
  ]) {
    assert.ok(desktopPkgs.includes(required), `desktop.txt missing required package: ${required}`);
  }

  const wsSet = new Set(wsPkgs);
  const overlap = desktopPkgs.filter((pkg) => wsSet.has(pkg));
  assert.deepEqual(overlap, [], `desktop.txt must not duplicate workstation.txt packages: ${overlap.join(', ')}`);

  // Containerfile must define base -> alan-os-workstation -> alan-os-desktop and reuse assemble-alan-os.sh --mode image
  const containerfile = fs.readFileSync(containerfilePath, 'utf8');
  assert.match(containerfile, /^FROM \$\{FEDORA_BOOTC_IMAGE\} AS base$/m);
  assert.match(containerfile, /^FROM base AS alan-os-workstation$/m);
  assert.match(containerfile, /^FROM alan-os-workstation AS alan-os-desktop$/m);
  assert.match(containerfile, /^ARG ALAN_DEFAULT_COMPOSITOR=niri$/m);
  assert.match(containerfile, /assemble-alan-os\.sh[\s\S]*--sku workstation[\s\S]*--mode image/);
  assert.match(containerfile, /assemble-alan-os\.sh[\s\S]*--sku desktop[\s\S]*--mode image[\s\S]*--compositor/);
  assert.match(containerfile, /--local-alan-comp-bin \/run\/alan-os-src\/bin\/alan-comp/);
  assert.match(containerfile, /test ! -e \/var\/lib\/alan\/credentials\/secrets\.key/);
  assert.match(containerfile, /bootc container lint/);
  // Zero duplicated units or package installs inside Containerfile
  assert.doesNotMatch(containerfile, /\[Unit\]|\[Service\]|\bdnf\s+install\b/);

  // Unit & config contracts
  const enrollUnit = readText('rootfs/usr/lib/systemd/system/alan-os-enroll-creds.service');
  assert.match(enrollUnit, /ConditionPathExists=!\/etc\/alan-os\/credential\.env/);
  assert.match(enrollUnit, /Before=alan-workstation\.service display-manager\.service/);
  assert.match(enrollUnit, /After=local-fs\.target systemd-sysusers\.service systemd-tmpfiles-setup\.service/);
  assert.match(enrollUnit, /^Environment=ALAN_OS_TPM2_POLICY=auto$/m);
  assert.match(enrollUnit, /^EnvironmentFile=-\/etc\/alan-os\/assembly\.env$/m);
  assert.match(
    enrollUnit,
    /^ExecStart=\/usr\/libexec\/alan-os\/enroll-disk-and-creds\.sh --tpm2-mode \$\{ALAN_OS_TPM2_POLICY\}$/m,
  );
  assert.doesNotMatch(enrollUnit, /\$\{[^}]*:-/);

  const wsService = readText('rootfs/usr/lib/systemd/system/alan-workstation.service');
  assert.match(wsService, /ExecStartPre=\/usr\/libexec\/alan-os\/init-workstation-config\.sh --profile workstation/);
  assert.match(wsService, /ExecStart=\/usr\/bin\/alan host serve --remote --no-stdin-eof --no-auto-mount/);
  assert.match(wsService, /Requires=alan-os-enroll-creds\.service/);
  assert.match(wsService, /ConditionPathExists=\/etc\/alan-os\/credential\.env/);
  assert.match(wsService, /^EnvironmentFile=\/etc\/alan-os\/credential\.env$/m);
  assert.match(wsService, /RuntimeDirectoryMode=0700/);
  assert.match(wsService, /StateDirectoryMode=0700/);
  assert.doesNotMatch(wsService, /ALAN_OS_WORKSTATION_DEFAULTS/);

  const compService = readText('rootfs/usr/lib/systemd/user/alan-sys-compositor.service');
  assert.match(compService, /ExecStart=\/usr\/bin\/alan __fileserver-sys-compositor --privileged-shell/);
  assert.match(compService, /^ConditionEnvironment=NIRI_SOCKET$/m);

  const hostService = readText('rootfs/usr/lib/systemd/user/alan-sys-host.service');
  assert.match(hostService, /ExecStart=\/usr\/bin\/alan __fileserver-sys-host --privileged-shell/);

  const alanHostService = readText('rootfs/usr/lib/systemd/user/alan-host.service');
  assert.match(alanHostService, /ExecStartPre=\/usr\/libexec\/alan-os\/init-workstation-config\.sh --profile desktop/);
  assert.match(alanHostService, /ExecStart=\/usr\/bin\/alan host serve --no-stdin-eof --no-auto-mount/);
  assert.match(alanHostService, /^EnvironmentFile=\/etc\/alan-os\/credential\.env$/m);
  assert.match(alanHostService, /^EnvironmentFile=-%E\/alan-os\/credential\.env$/m);
  assert.match(alanHostService, /Restart=on-failure/);
  assert.doesNotMatch(alanHostService, /^Wants=.*alan-sys-compositor\.service/m);

  const guiService = readText('rootfs/usr/lib/systemd/user/alan-gui.service');
  assert.match(guiService, /After=.*alan-host\.service/);
  assert.match(guiService, /Wants=.*alan-host\.service/);
  assert.doesNotMatch(guiService, /^Wants=.*alan-sys-compositor\.service/m);
  assert.match(guiService, /ExecStartPre=\/usr\/libexec\/alan-os\/wait-for-sysfs-ready\.sh/);
  assert.match(guiService, /ExecStart=\/usr\/bin\/alan-gui/);
  assert.match(guiService, /Restart=on-failure/);
  assert.match(guiService, /^EnvironmentFile=\/etc\/alan-os\/credential\.env$/m);
  assert.match(guiService, /^EnvironmentFile=-%E\/alan-os\/credential\.env$/m);
  assert.doesNotMatch(guiService, /ALAN_OS_WORKSTATION_DEFAULTS/);

  const greetdConfig = readText('rootfs/etc/greetd/config.toml');
  assert.match(greetdConfig, /--sessions \/usr\/share\/wayland-sessions/);
  assert.match(greetdConfig, /--remember-session/);
  assert.match(greetdConfig, /--cmd '\/usr\/libexec\/alan-os\/start-session\.sh niri'/);

  const niriDesktop = readText('rootfs/usr/share/wayland-sessions/alan-os-niri.desktop');
  assert.match(niriDesktop, /^Name=AlanOS \(niri\)$/m);
  assert.match(niriDesktop, /^Exec=\/usr\/libexec\/alan-os\/start-session\.sh niri$/m);

  const compDesktop = readText('rootfs/usr/share/wayland-sessions/alan-os-comp.desktop');
  assert.match(compDesktop, /^Name=AlanOS \(alan-comp\)$/m);
  assert.match(compDesktop, /^Exec=\/usr\/libexec\/alan-os\/start-session\.sh alan-comp$/m);

  // Exact locked /etc/alan-os/alan-comp.toml contract shared with apps/alan-comp (Slice 7b)
  const compToml = readText('rootfs/etc/alan-os/alan-comp.toml');
  assert.equal(
    compToml.trim(),
    [
      'schema_version = 1',
      '',
      '[layout]',
      'default_column_width = 0.5',
      'gap_px = 8',
      'focus_follows_mouse = false',
      '',
      '[input]',
      'repeat_delay_ms = 250',
      'repeat_rate = 30',
      '',
      '[keybindings]',
      'spawn_terminal = ["foot"]',
    ].join('\n'),
  );

  const niriConfig = readText('rootfs/etc/alan-os/niri/config.kdl');
  assert.match(niriConfig, /WAYLAND_DISPLAY/);
  assert.match(niriConfig, /NIRI_SOCKET/);
  assert.match(niriConfig, /systemctl --user import-environment/);
  assert.match(niriConfig, /alan-sys-compositor\.service/);
  assert.match(niriConfig, /alan-sys-host\.service/);
  assert.match(niriConfig, /alan-host\.service/);
  assert.match(niriConfig, /alan-gui\.service/);
  assert.match(niriConfig, /spawn "\/usr\/libexec\/alan-os\/with-credential-env\.sh" "foot"/);

  const defaultsToml = readText('rootfs/etc/alan-os/workstation-defaults.toml');
  assert.match(defaultsToml, /allow_full_home_by_default = false/);
  assert.match(defaultsToml, /runtime_desktop_allowed_subpaths\s*=\s*\[\s*"Projects",\s*"Documents",\s*"Notes",?\s*\]/);
  assert.match(defaultsToml, /"~\/Projects"/);
  assert.match(defaultsToml, /"~\/Documents"/);
  assert.match(defaultsToml, /"~\/Notes"/);
  assert.match(defaultsToml, /forbid_org_freedesktop_secrets_default = true/);
  assert.doesNotMatch(defaultsToml, /"(\$HOME|\$\{HOME\}|~|\/home|~\/)"/);

  // OS substrate drop-ins (Landlock kargs, sysusers kvm, Btrfs/LUKS2 layout, bootc-image-builder)
  const kargsToml = readText('rootfs/usr/lib/bootc/kargs.d/10-alan-os-security.toml');
  assert.match(kargsToml, /^kargs\s*=\s*\["lsm=landlock,lockdown,yama,integrity,selinux,bpf"\]$/m);

  const sysusersConf = readText('rootfs/usr/lib/sysusers.d/alan-os.conf');
  assert.match(sysusersConf, /^u alan - /m);
  assert.match(sysusersConf, /^m alan kvm$/m);

  const storageToml = readText('rootfs/etc/alan-os/storage-layout.toml');
  assert.match(storageToml, /^filesystem = "btrfs"$/m);
  assert.match(storageToml, /compress=zstd:1/);
  assert.match(storageToml, /noatime/);
  assert.match(storageToml, /^name = "@"$/m);
  assert.match(storageToml, /^name = "@home"$/m);
  assert.match(storageToml, /^name = "@var-lib-alan"$/m);
  assert.match(storageToml, /^luks_version = 2$/m);
  assert.match(storageToml, /^require_recovery_keyslot = true$/m);
  assert.match(storageToml, /^tpm2_pcrs = \[7\]$/m);

  const bibToml = readText('bootc-image-builder.toml');
  assert.match(bibToml, /^\[\[customizations\.filesystem\]\]$/m);
  assert.match(bibToml, /^mountpoint\s*=\s*"\/"$/m);
  assert.match(bibToml, /^minsize\s*=\s*"12 GiB"$/m);
  assert.match(bibToml, /^\[customizations\.kernel\]$/m);
  assert.match(bibToml, /lsm=landlock/);

  // CI workflow guard for .github/workflows/alan-os-image.yml
  const imageWorkflow = fs.readFileSync(
    path.join(repoRoot, '.github', 'workflows', 'alan-os-image.yml'),
    'utf8',
  );
  assert.match(imageWorkflow, /^permissions:\n  contents: read$/m);
  assert.match(imageWorkflow, /persist-credentials: false/);
  assert.match(imageWorkflow, /timeout-minutes:/);
  assert.match(imageWorkflow, /--target alan-os-workstation/);
  assert.match(imageWorkflow, /--target alan-os-desktop/);
  assert.match(imageWorkflow, /bootc install to-disk/);
  assert.match(imageWorkflow, /verify-bootc-update-rollback\.sh/);
  assert.match(imageWorkflow, /verify-host\.sh/);
});

test('staged --root --mode image across workstation/desktop x auto/required/disabled never bakes secrets.key', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-image-matrix-');
  const binSrc = path.join(tmp, 'bins');
  fs.mkdirSync(binSrc, { recursive: true });
  const fakeAlan = makeFakeBin(
    binSrc,
    'alan',
    `#!/usr/bin/env bash
set -euo pipefail
if [[ "\${1:-}" == "doctor" && "\${2:-}" == "--json" ]]; then
  if [[ "\${ALAN_CREDENTIAL_BACKEND:-}" == "systemd-creds" ]]; then
    printf '{"healthy":true,"environment":{"credential_backend":{"backend_id":"systemd_creds","trust_level":"hardware_sealed","disclosure":"ok","encrypted_at_rest":true,"shared_with_same_uid_session":false}}}\\n'
  else
    printf '{"healthy":true,"environment":{"credential_backend":{"backend_id":"secrets_enc","trust_level":"session_envelope","disclosure":"ok","encrypted_at_rest":true,"shared_with_same_uid_session":false}}}\\n'
  fi
  exit 0
fi
echo alan
`,
  );
  const fakeGui = makeFakeBin(binSrc, 'alan-gui', '#!/usr/bin/env bash\necho alan-gui\n');

  for (const sku of ['workstation', 'desktop']) {
    for (const tpm2 of ['auto', 'required', 'disabled']) {
      const stageRoot = path.join(tmp, `img-${sku}-${tpm2}`);
      fs.mkdirSync(stageRoot, { recursive: true });

      const args = [
        '--sku',
        sku,
        '--mode',
        'image',
        '--tpm2',
        tpm2,
        '--root',
        stageRoot,
        '--skip-packages',
        '--local-alan-bin',
        fakeAlan,
      ];
      if (sku === 'desktop') args.push('--local-alan-gui-bin', fakeGui);

      const res = runBash(assembleScript, args);
      assert.equal(res.status, 0, `${sku}/${tpm2} image assembly failed:\n${res.stdout}\n${res.stderr}`);

      // CRITICAL SECURITY INVARIANT: zero secrets.key anywhere inside image root
      assert.deepEqual(
        findFilesNamed(stageRoot, 'secrets.key'),
        [],
        `--mode image (${sku}/${tpm2}) must NEVER bake secrets.key`,
      );

      assert.equal(fs.existsSync(path.join(stageRoot, 'usr/bin/alan')), true);
      assert.equal(fs.existsSync(path.join(stageRoot, 'etc/alan-os/workstation-defaults.toml')), true);
      assert.equal(fs.existsSync(path.join(stageRoot, 'etc/alan-os/storage-layout.toml')), true);
      assert.equal(fs.existsSync(path.join(stageRoot, 'usr/lib/bootc/kargs.d/10-alan-os-security.toml')), true);
      assert.equal(fs.existsSync(path.join(stageRoot, 'usr/lib/tmpfiles.d/alan-os.conf')), true);
      assert.equal(fs.existsSync(path.join(stageRoot, 'usr/lib/sysusers.d/alan-os.conf')), true);
      assert.equal(fs.existsSync(path.join(stageRoot, 'usr/lib/systemd/system/alan-os-enroll-creds.service')), true);
      assert.equal(
        fs.lstatSync(path.join(stageRoot, 'etc/systemd/system/multi-user.target.wants/alan-os-enroll-creds.service')).isSymbolicLink(),
        true,
        `${sku}/${tpm2} image must enable first-boot alan-os-enroll-creds.service`,
      );
      assert.equal(fs.existsSync(path.join(stageRoot, 'usr/libexec/alan-os/enroll-disk-and-creds.sh')), true);
      assert.equal(fs.existsSync(path.join(stageRoot, 'usr/libexec/alan-os/init-workstation-config.sh')), true);
      assert.equal(fs.existsSync(path.join(stageRoot, 'usr/libexec/alan-os/wait-for-sysfs-ready.sh')), true);
      assert.equal(fs.existsSync(path.join(stageRoot, 'usr/libexec/alan-os/with-credential-env.sh')), true);
      assert.equal(fs.existsSync(path.join(stageRoot, 'etc/profile.d/alan-os-credentials.sh')), true);
      assert.equal(fs.existsSync(path.join(stageRoot, 'usr/libexec/alan-os/verify-host.sh')), true);
      assert.equal(fs.existsSync(path.join(stageRoot, 'usr/libexec/alan-os/verify-bootc-update-rollback.sh')), true);

      if (sku === 'workstation') {
        assert.equal(
          fs.lstatSync(path.join(stageRoot, 'etc/systemd/system/multi-user.target.wants/alan-workstation.service')).isSymbolicLink(),
          true,
        );
        assert.equal(fs.existsSync(path.join(stageRoot, 'etc/greetd/config.toml')), false);
        assert.equal(fs.existsSync(path.join(stageRoot, 'usr/bin/alan-gui')), false);
      } else {
        assert.equal(fs.existsSync(path.join(stageRoot, 'usr/bin/alan-gui')), true);
        assert.equal(fs.existsSync(path.join(stageRoot, 'etc/greetd/config.toml')), true);
        assert.equal(fs.existsSync(path.join(stageRoot, 'etc/alan-os/niri/config.kdl')), true);
        assert.equal(fs.existsSync(path.join(stageRoot, 'etc/alan-os/alan-comp.toml')), true);
        assert.equal(fs.existsSync(path.join(stageRoot, 'usr/libexec/alan-os/start-session.sh')), true);
        assert.equal(fs.existsSync(path.join(stageRoot, 'usr/share/wayland-sessions/alan-os-niri.desktop')), true);
        assert.equal(fs.existsSync(path.join(stageRoot, 'usr/share/wayland-sessions/alan-os-comp.desktop')), true);
        assert.equal(
          fs.lstatSync(path.join(stageRoot, 'etc/systemd/system/display-manager.service')).isSymbolicLink(),
          true,
        );
        assert.equal(
          fs.existsSync(path.join(stageRoot, 'etc/systemd/system/multi-user.target.wants/alan-workstation.service')),
          false,
        );
        assert.equal(
          fs.existsSync(
            path.join(stageRoot, 'etc/systemd/user/graphical-session.target.wants/alan-sys-compositor.service'),
          ),
          false,
          'alan-sys-compositor.service must not be globally enabled in graphical-session.target.wants',
        );
        for (const unit of [
          'alan-sys-host.service',
          'alan-host.service',
          'alan-gui.service',
        ]) {
          assert.equal(
            fs.lstatSync(path.join(stageRoot, 'etc/systemd/user/graphical-session.target.wants', unit)).isSymbolicLink(),
            true,
            `desktop image missing enabled user unit ${unit}`,
          );
        }
        const skelWs = path.join(stageRoot, 'etc/skel/.local/share/Alan/Host Store/workstation.toml');
        assert.equal(fs.statSync(skelWs).mode & 0o7777, 0o600, '/etc/skel workstation.toml must be 0600');
        assert.match(
          fs.readFileSync(skelWs, 'utf8'),
          /^\[read_root\]\nenabled = true\nallowed_subpaths = \["Projects", "Documents", "Notes"\]$/m,
        );
        for (const dirName of ['Projects', 'Documents', 'Notes']) {
          assert.equal(fs.statSync(path.join(stageRoot, 'etc/skel', dirName)).isDirectory(), true);
        }
      }

      // --image-check passes cleanly on unenrolled image root (including substrate_configs)
      const imgCheck = runBash(verifyScript, [
        '--image-check',
        '--expect-sku',
        sku,
        '--root',
        stageRoot,
        '--json',
      ]);
      assert.equal(imgCheck.status, 0, `${sku}/${tpm2} --image-check failed:\n${imgCheck.stdout}\n${imgCheck.stderr}`);
      const imgCheckJson = JSON.parse(imgCheck.stdout);
      const imgChecks = Object.fromEntries(imgCheckJson.checks.map((c) => [c.name, c]));
      assert.equal(imgChecks.sku_units.status, 'PASS');
      assert.equal(imgChecks.substrate_configs.status, 'PASS');
      assert.equal(imgChecks.no_baked_image_key.status, 'PASS');
      assert.equal(imgChecks.credential_and_tpm2_posture.status, 'SKIP');

      // All --mode image builds defer credential.env to first-boot alan-os-enroll-creds.service
      // using ALAN_OS_TPM2_POLICY recorded in assembly.env.
      const credEnvPath = path.join(stageRoot, 'etc/alan-os/credential.env');
      assert.equal(fs.existsSync(credEnvPath), false, `${sku}/${tpm2} image must defer credential.env to first boot`);
      const assemblyEnv = fs.readFileSync(path.join(stageRoot, 'etc/alan-os/assembly.env'), 'utf8');
      assert.match(assemblyEnv, new RegExp(`^ALAN_OS_TPM2_POLICY=${tpm2}$`, 'm'));

      // Simulate first-boot alan-os-enroll-creds.service execution on the staged image root.
      const stagedEnroll = path.join(stageRoot, 'usr/libexec/alan-os/enroll-disk-and-creds.sh');
      if (tpm2 === 'required') {
        const noTpmBoot = runBash(stagedEnroll, ['--tpm2-mode', tpm2, '--root', stageRoot]);
        assert.notEqual(noTpmBoot.status, 0, `${sku} required-TPM2 image first boot without /dev/tpmrm0 must fail closed`);
        assert.equal(fs.existsSync(credEnvPath), false);
        fs.mkdirSync(path.join(stageRoot, 'dev'), { recursive: true });
        fs.writeFileSync(path.join(stageRoot, 'dev', 'tpmrm0'), '');
        const withTpmBoot = runBash(stagedEnroll, ['--tpm2-mode', tpm2, '--root', stageRoot]);
        assert.equal(withTpmBoot.status, 0, withTpmBoot.stdout + withTpmBoot.stderr);
        const enrolledEnv = fs.readFileSync(credEnvPath, 'utf8');
        assert.match(enrolledEnv, /^ALAN_CREDENTIAL_BACKEND=systemd-creds$/m);
        assert.match(enrolledEnv, /^ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2$/m);
      } else {
        const firstBoot = runBash(stagedEnroll, ['--tpm2-mode', tpm2, '--root', stageRoot]);
        assert.equal(firstBoot.status, 0, firstBoot.stdout + firstBoot.stderr);
        const enrolledEnv = fs.readFileSync(credEnvPath, 'utf8');
        assert.match(enrolledEnv, /^ALAN_CREDENTIAL_BACKEND=envelope$/m);
        assert.match(enrolledEnv, /^ALAN_OS_TPM2_POSTURE=absent_session_envelope$/m);
        const enrolledKey = path.join(stageRoot, 'var/lib/alan/credentials/secrets.key');
        assert.equal(fs.statSync(enrolledKey).mode & 0o7777, 0o600);
        // Post-first-boot image root passes verify-host.sh without false-failing no_baked_image_key
        const postBootVerify = runBash(verifyScript, [
          '--expect-sku',
          sku,
          '--allow-no-tpm2',
          '--root',
          stageRoot,
          '--json',
        ]);
        assert.equal(postBootVerify.status, 0, postBootVerify.stdout + postBootVerify.stderr);
        const postBootJson = JSON.parse(postBootVerify.stdout);
        const postChecks = Object.fromEntries(postBootJson.checks.map((c) => [c.name, c]));
        assert.equal(postChecks.no_baked_image_key.status, 'PASS');
        assert.equal(postChecks.credential_and_tpm2_posture.status, 'PASS');
      }
    }
  }
});

test('staged --root --mode host enforces TPM2 fail-closed, No-TPM2 SessionEnvelope, idempotency, and Asahi preservation', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-host-matrix-');
  const binSrc = path.join(tmp, 'bins');
  fs.mkdirSync(binSrc, { recursive: true });
  const fakeAlan = makeFakeBin(binSrc, 'alan', '#!/usr/bin/env bash\necho alan\n');
  const fakeGui = makeFakeBin(binSrc, 'alan-gui', '#!/usr/bin/env bash\necho alan-gui\n');

  for (const sku of ['workstation', 'desktop']) {
    // 1. tpm2=required WITHOUT /dev/tpmrm0 MUST fail closed
    const reqMissingRoot = path.join(tmp, `host-${sku}-req-missing`);
    fs.mkdirSync(reqMissingRoot, { recursive: true });
    const reqFail = runBash(assembleScript, [
      '--sku',
      sku,
      '--mode',
      'host',
      '--tpm2',
      'required',
      '--root',
      reqMissingRoot,
      '--skip-packages',
    ]);
    assert.notEqual(reqFail.status, 0, `${sku} host tpm2=required without /dev/tpmrm0 must fail closed`);
    assert.match(reqFail.stderr, /TPM2 is required/i);
    assert.equal(fs.existsSync(path.join(reqMissingRoot, 'etc/alan-os/credential.env')), false);

    // 2. tpm2=required WITH staged /dev/tpmrm0 -> HardwareSealed systemd-creds, no secrets.key
    const reqPresentRoot = path.join(tmp, `host-${sku}-req-present`);
    fs.mkdirSync(path.join(reqPresentRoot, 'dev'), { recursive: true });
    fs.writeFileSync(path.join(reqPresentRoot, 'dev', 'tpmrm0'), '');
    const reqPass = runBash(assembleScript, [
      '--sku',
      sku,
      '--mode',
      'host',
      '--tpm2',
      'required',
      '--root',
      reqPresentRoot,
      '--skip-packages',
      '--local-alan-bin',
      fakeAlan,
      ...(sku === 'desktop' ? ['--local-alan-gui-bin', fakeGui] : []),
    ]);
    assert.equal(reqPass.status, 0, reqPass.stdout + reqPass.stderr);
    const reqCredEnv = fs.readFileSync(path.join(reqPresentRoot, 'etc/alan-os/credential.env'), 'utf8');
    assert.match(reqCredEnv, /^ALAN_CREDENTIAL_BACKEND=systemd-creds$/m);
    assert.match(reqCredEnv, /^ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2$/m);
    assert.match(reqCredEnv, /^ALAN_OS_TPM2_POSTURE=tpm2_hardware_sealed$/m);
    assert.deepEqual(findFilesNamed(reqPresentRoot, 'secrets.key'), []);

    // 3. tpm2=auto WITH staged /dev/tpmrm0 -> also selects HardwareSealed
    const autoPresentRoot = path.join(tmp, `host-${sku}-auto-present`);
    fs.mkdirSync(path.join(autoPresentRoot, 'dev'), { recursive: true });
    fs.writeFileSync(path.join(autoPresentRoot, 'dev', 'tpmrm0'), '');
    const autoPresentRes = runBash(assembleScript, [
      '--sku',
      sku,
      '--mode',
      'host',
      '--tpm2',
      'auto',
      '--root',
      autoPresentRoot,
      '--skip-packages',
    ]);
    assert.equal(autoPresentRes.status, 0, autoPresentRes.stdout + autoPresentRes.stderr);
    const autoPresentEnv = fs.readFileSync(path.join(autoPresentRoot, 'etc/alan-os/credential.env'), 'utf8');
    assert.match(autoPresentEnv, /^ALAN_CREDENTIAL_BACKEND=systemd-creds$/m);
    assert.match(autoPresentEnv, /^ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2$/m);

    // 4. tpm2=auto WITHOUT /dev/tpmrm0 and tpm2=disabled -> SessionEnvelope with 0600 >=32B keyfile
    for (const mode of ['auto', 'disabled']) {
      const noTpmRoot = path.join(tmp, `host-${sku}-${mode}-notpm`);
      fs.mkdirSync(noTpmRoot, { recursive: true });
      const res = runBash(assembleScript, [
        '--sku',
        sku,
        '--mode',
        'host',
        '--tpm2',
        mode,
        '--root',
        noTpmRoot,
        '--skip-packages',
        '--local-alan-bin',
        fakeAlan,
        ...(sku === 'desktop' ? ['--local-alan-gui-bin', fakeGui] : []),
      ]);
      assert.equal(res.status, 0, res.stdout + res.stderr);

      const credEnv = fs.readFileSync(path.join(noTpmRoot, 'etc/alan-os/credential.env'), 'utf8');
      assert.match(credEnv, /^ALAN_CREDENTIAL_BACKEND=envelope$/m);
      assert.match(credEnv, /^ALAN_CREDENTIAL_KEY_FILE=\/var\/lib\/alan\/credentials\/secrets\.key$/m);
      assert.match(credEnv, /^ALAN_OS_TPM2_POSTURE=absent_session_envelope$/m);
      assert.doesNotMatch(credEnv, /^ALAN_SYSTEMD_CREDS_KEY_MODE=/m);
      assert.doesNotMatch(credEnv, /hardware_sealed/i);

      const keyPath = path.join(noTpmRoot, 'var/lib/alan/credentials/secrets.key');
      const keyStat = fs.lstatSync(keyPath);
      assert.equal(keyStat.isFile(), true);
      assert.equal(keyStat.isSymbolicLink(), false);
      assert.equal(keyStat.mode & 0o777, 0o600, 'secrets.key must be 0600');
      assert.ok(keyStat.size >= 32, `secrets.key must be >= 32 bytes (got ${keyStat.size})`);

      // Idempotency: re-running preserves existing key byte-for-byte
      const firstKeyBytes = fs.readFileSync(keyPath);
      const rerun = runBash(assembleScript, [
        '--sku',
        sku,
        '--mode',
        'host',
        '--tpm2',
        mode,
        '--root',
        noTpmRoot,
        '--skip-packages',
      ]);
      assert.equal(rerun.status, 0, rerun.stdout + rerun.stderr);
      assert.deepEqual(fs.readFileSync(keyPath), firstKeyBytes, 're-running host assembly must preserve existing secrets.key');
    }
  }

  // 5. Apple Silicon Fedora Asahi preservation in --mode host
  const asahiRoot = path.join(tmp, 'host-asahi');
  fs.mkdirSync(path.join(asahiRoot, 'boot/efi/m1n1'), { recursive: true });
  fs.mkdirSync(path.join(asahiRoot, 'boot/dtb/apple'), { recursive: true });
  const m1n1File = path.join(asahiRoot, 'boot/efi/m1n1/boot.bin');
  fs.writeFileSync(m1n1File, 'asahi-m1n1-sentinel');

  // Dry-run without --skip-packages proves dnf excludes Asahi kernel/bootloader stack
  const asahiDry = runBash(assembleScript, [
    '--sku',
    'desktop',
    '--mode',
    'host',
    '--tpm2',
    'disabled',
    '--root',
    asahiRoot,
    '--dry-run',
  ]);
  assert.equal(asahiDry.status, 0, asahiDry.stdout + asahiDry.stderr);
  assert.match(asahiDry.stdout, /asahi_preserved=true/);
  assert.match(asahiDry.stdout, /--exclude=.*asahi-\\?\*.*m1n1\\?\*.*u-boot\\?\*/);

  // Real staged run leaves m1n1 untouched and records ALAN_OS_ASAHI_PRESERVED=true
  const asahiReal = runBash(assembleScript, [
    '--sku',
    'desktop',
    '--mode',
    'host',
    '--tpm2',
    'disabled',
    '--root',
    asahiRoot,
    '--skip-packages',
  ]);
  assert.equal(asahiReal.status, 0, asahiReal.stdout + asahiReal.stderr);
  assert.equal(fs.readFileSync(m1n1File, 'utf8'), 'asahi-m1n1-sentinel');
  const assemblyEnv = fs.readFileSync(path.join(asahiRoot, 'etc/alan-os/assembly.env'), 'utf8');
  assert.match(assemblyEnv, /^ALAN_OS_ASAHI_PRESERVED=true$/m);

  // 6. Symlinked --local-alan-bin fails closed
  const symBin = path.join(tmp, 'alan-symlink');
  fs.symlinkSync(fakeAlan, symBin);
  const symBinRes = runBash(assembleScript, [
    '--sku',
    'workstation',
    '--mode',
    'image',
    '--root',
    path.join(tmp, 'img-sym-bin'),
    '--skip-packages',
    '--local-alan-bin',
    symBin,
  ]);
  assert.notEqual(symBinRes.status, 0, 'symlinked --local-alan-bin must fail closed');
  assert.match(symBinRes.stderr, /must not be a symlink/);
});

test('enroll-disk-and-creds.sh --dry-run and fail-closed symlink/image-build guards work as specified', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-enroll-');

  // 1. Dry-run with TPM2 present
  const tpmRoot = path.join(tmp, 'tpm-present');
  fs.mkdirSync(path.join(tpmRoot, 'dev'), { recursive: true });
  fs.writeFileSync(path.join(tpmRoot, 'dev', 'tpmrm0'), '');
  const dryTpm = runBash(enrollScript, [
    '--tpm2-mode',
    'auto',
    '--luks-device',
    '/dev/nvme0n1p3',
    '--root',
    tpmRoot,
    '--dry-run',
  ]);
  assert.equal(dryTpm.status, 0, dryTpm.stdout + dryTpm.stderr);
  assert.match(dryTpm.stdout, /systemd-cryptenroll --recovery-key \/dev\/nvme0n1p3/);
  assert.match(dryTpm.stdout, /systemd-cryptenroll --tpm2-device=auto --tpm2-pcrs=7 \/dev\/nvme0n1p3/);
  assert.match(dryTpm.stdout, /ALAN_CREDENTIAL_BACKEND=systemd-creds/);
  assert.match(dryTpm.stdout, /ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2/);
  assert.match(dryTpm.stdout, /alan doctor --json/);
  assert.equal(fs.existsSync(path.join(tpmRoot, 'etc/alan-os/credential.env')), false, '--dry-run must not write files');

  // 2. Dry-run with No-TPM2 disabled
  const noTpmRoot = path.join(tmp, 'no-tpm');
  fs.mkdirSync(noTpmRoot, { recursive: true });
  const dryNoTpm = runBash(enrollScript, [
    '--tpm2-mode',
    'disabled',
    '--luks-device',
    '/dev/nvme0n1p5',
    '--root',
    noTpmRoot,
    '--dry-run',
  ]);
  assert.equal(dryNoTpm.status, 0, dryNoTpm.stdout + dryNoTpm.stderr);
  assert.match(dryNoTpm.stdout, /systemd-cryptenroll --recovery-key \/dev\/nvme0n1p5/);
  assert.doesNotMatch(dryNoTpm.stdout, /--tpm2-device=auto/);
  assert.match(dryNoTpm.stdout, /ALAN_CREDENTIAL_BACKEND=envelope/);
  assert.match(dryNoTpm.stdout, /ALAN_OS_TPM2_POSTURE=absent_session_envelope/);
  assert.match(dryNoTpm.stdout, /alan doctor --json/);
  assert.equal(fs.existsSync(path.join(noTpmRoot, 'var/lib/alan/credentials/secrets.key')), false);

  // 3. Dry-run with required & missing TPM2 MUST STILL FAIL CLOSED
  const dryReqFail = runBash(enrollScript, [
    '--tpm2-mode',
    'required',
    '--root',
    noTpmRoot,
    '--dry-run',
  ]);
  assert.notEqual(dryReqFail.status, 0, '--tpm2-mode required must fail closed even under --dry-run');
  assert.match(dryReqFail.stderr, /TPM2 mode is 'required'/);

  // 4. Refuses key creation if ALAN_OS_IMAGE_BUILD=1
  const imgGuard = runBash(
    enrollScript,
    ['--tpm2-mode', 'disabled', '--root', noTpmRoot],
    { ALAN_OS_IMAGE_BUILD: '1' },
  );
  assert.notEqual(imgGuard.status, 0);
  assert.match(imgGuard.stderr, /ALAN_OS_IMAGE_BUILD=1/);

  // 5. Symlinked key file fails closed
  const symRoot = path.join(tmp, 'sym-root');
  fs.mkdirSync(path.join(symRoot, 'var/lib/alan/credentials'), { recursive: true });
  const targetFile = path.join(tmp, 'outside.key');
  fs.writeFileSync(targetFile, '0'.repeat(48), { mode: 0o600 });
  fs.symlinkSync(targetFile, path.join(symRoot, 'var/lib/alan/credentials/secrets.key'));
  const symRes = runBash(enrollScript, ['--tpm2-mode', 'disabled', '--root', symRoot]);
  assert.notEqual(symRes.status, 0);
  assert.match(symRes.stderr, /symlinked credential key file/);

  // 6. Per-user co-located --credential-env + --key-file preserves 0700 dir and 0600 files
  const userConfigDir = path.join(tmp, 'user-home', '.config', 'alan-os');
  const userCredEnv = path.join(userConfigDir, 'credential.env');
  const userKeyFile = path.join(userConfigDir, 'secrets.key');
  const colocatedRes = runBash(enrollScript, [
    '--tpm2-mode',
    'disabled',
    '--credential-env',
    userCredEnv,
    '--key-file',
    userKeyFile,
  ]);
  assert.equal(colocatedRes.status, 0, colocatedRes.stdout + colocatedRes.stderr);
  assert.equal(fs.statSync(userConfigDir).mode & 0o7777, 0o700, 'co-located key/env dir must stay 0700');
  assert.equal(fs.statSync(userKeyFile).mode & 0o7777, 0o600, 'co-located secrets.key must be 0600');
  assert.equal(fs.statSync(userCredEnv).mode & 0o7777, 0o600, 'co-located credential.env must be 0600');

  // 7. Existing executable key file (0700) fails closed on re-run
  fs.chmodSync(userKeyFile, 0o700);
  const execKeyRes = runBash(enrollScript, [
    '--tpm2-mode',
    'disabled',
    '--credential-env',
    userCredEnv,
    '--key-file',
    userKeyFile,
  ]);
  assert.notEqual(execKeyRes.status, 0, 'executable 0700 key file must fail closed');
  assert.match(execKeyRes.stderr, /invalid permissions/);
});

test('verify-host.sh --json --check-16k-pages enforces TPM2, No-TPM2, socket perms, image key guard, and truthful 16K KVM probe', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-verify-');
  const binSrc = path.join(tmp, 'bins');
  fs.mkdirSync(binSrc, { recursive: true });

  const mockEnvelopeAlan = makeMockAlanDoctor(binSrc, 'alan-envelope', {
    backendId: 'secrets_enc',
    trustLevel: 'session_envelope',
  });
  const mockTpmAlan = makeMockAlanDoctor(binSrc, 'alan-tpm', {
    backendId: 'systemd_creds',
    trustLevel: 'hardware_sealed',
  });
  const mockFakeHwAlan = makeMockAlanDoctor(binSrc, 'alan-fake-hw', {
    backendId: 'secrets_enc',
    trustLevel: 'hardware_sealed',
  });
  const fakeGui = makeFakeBin(binSrc, 'alan-gui', '#!/usr/bin/env bash\necho alan-gui\n');

  // 1. Desktop No-TPM2 staged host (simulating 16K-page M1 Pro Fedora Asahi)
  const desktopNoTpm = path.join(tmp, 'verify-desktop-notpm');
  fs.mkdirSync(desktopNoTpm, { recursive: true });
  const asm1 = runBash(assembleScript, [
    '--sku',
    'desktop',
    '--mode',
    'host',
    '--tpm2',
    'disabled',
    '--root',
    desktopNoTpm,
    '--skip-packages',
    '--local-alan-bin',
    mockEnvelopeAlan,
    '--local-alan-gui-bin',
    fakeGui,
  ]);
  assert.equal(asm1.status, 0, asm1.stdout + asm1.stderr);

  // Force ALAN_OS_PAGESIZE=16384 in assembly.env to deterministically verify 16K-page reporting on both 4K Linux CI and 16K macOS
  const asmEnvPath = path.join(desktopNoTpm, 'etc/alan-os/assembly.env');
  fs.writeFileSync(
    asmEnvPath,
    fs.readFileSync(asmEnvPath, 'utf8').replace(/^ALAN_OS_PAGESIZE=.*$/m, 'ALAN_OS_PAGESIZE=16384'),
  );

  // Create a private 0700 sysfs socket dir with a 0600 socket fixture
  const sysfsDir = path.join(tmp, 'sysfs-private');
  fs.mkdirSync(sysfsDir, { mode: 0o700 });
  fs.chmodSync(sysfsDir, 0o700);
  fs.writeFileSync(path.join(sysfsDir, 'sys-security.sock'), '', { mode: 0o600 });

  // 1a. Without --allow-no-tpm2 -> MUST FAIL CLOSED
  const failWithoutFlag = runBash(verifyScript, [
    '--expect-sku',
    'desktop',
    '--root',
    desktopNoTpm,
    '--sysfs-dir',
    sysfsDir,
    '--json',
  ]);
  assert.notEqual(failWithoutFlag.status, 0, 'No-TPM2 host without --allow-no-tpm2 must fail closed');
  const failJson = JSON.parse(failWithoutFlag.stdout);
  assert.equal(failJson.overall, 'FAIL');
  const credCheckFail = failJson.checks.find((c) => c.name === 'credential_and_tpm2_posture');
  assert.equal(credCheckFail?.status, 'FAIL');

  // 1b. With --allow-no-tpm2 --check-16k-pages -> PASS, and libkrun_kvm_16k reports UNSUPPORTED_16K_KVM truthfully
  const pass16k = runBash(verifyScript, [
    '--expect-sku',
    'desktop',
    '--allow-no-tpm2',
    '--check-16k-pages',
    '--root',
    desktopNoTpm,
    '--sysfs-dir',
    sysfsDir,
    '--json',
  ]);
  assert.equal(pass16k.status, 0, pass16k.stdout + pass16k.stderr);
  const passJson = JSON.parse(pass16k.stdout);
  assert.equal(passJson.overall, 'PASS');
  assert.equal(passJson.pagesize, 16384);
  const byName = Object.fromEntries(passJson.checks.map((c) => [c.name, c]));
  assert.equal(byName.sku_units.status, 'PASS');
  assert.equal(byName.no_baked_image_key.status, 'PASS');
  assert.equal(byName.credential_and_tpm2_posture.status, 'PASS');
  assert.match(byName.credential_and_tpm2_posture.detail, /doctor=verified\(secrets_enc\/session_envelope\)/);
  assert.equal(byName.sysfs_socket_perms.status, 'PASS');
  assert.equal(byName.pagesize_16k.status, 'PASS');
  assert.equal(byName.alan_gui_restart_survival.status, 'PASS');
  assert.equal(byName.libkrun_kvm_16k.status, 'UNSUPPORTED_16K_KVM');

  // 1c. Doctor falsely reporting hardware_sealed on a No-TPM2 host -> MUST FAIL CLOSED
  const fakeHwRes = runBash(verifyScript, [
    '--expect-sku',
    'desktop',
    '--allow-no-tpm2',
    '--root',
    desktopNoTpm,
    '--alan-bin',
    mockFakeHwAlan,
    '--json',
  ]);
  assert.notEqual(fakeHwRes.status, 0, 'No-TPM2 host claiming hardware_sealed via doctor must fail closed');
  const fakeHwJson = JSON.parse(fakeHwRes.stdout);
  assert.equal(
    fakeHwJson.checks.find((c) => c.name === 'credential_and_tpm2_posture')?.status,
    'FAIL',
  );

  // 1d. Broad sysfs socket dir perms (0755) -> MUST FAIL CLOSED
  fs.chmodSync(sysfsDir, 0o755);
  const badPermRes = runBash(verifyScript, [
    '--expect-sku',
    'desktop',
    '--allow-no-tpm2',
    '--root',
    desktopNoTpm,
    '--sysfs-dir',
    sysfsDir,
    '--json',
  ]);
  assert.notEqual(badPermRes.status, 0, '0755 sysfs dir must fail closed');
  const badPermJson = JSON.parse(badPermRes.stdout);
  assert.equal(badPermJson.checks.find((c) => c.name === 'sysfs_socket_perms')?.status, 'FAIL');

  // 1e. Ambient ALAN_CREDENTIAL_KEY_FILE / ALAN_SYSTEMD_CREDS_KEY_MODE must not leak into alan doctor
  fs.chmodSync(sysfsDir, 0o700);
  const leakDetectorAlan = makeFakeBin(
    binSrc,
    'alan-leak-detector',
    `#!/usr/bin/env bash
set -euo pipefail
if [[ "\${ALAN_SYSTEMD_CREDS_KEY_MODE:-}" == "leaked_ambient" ]]; then
  echo "leaked ambient key mode" >&2
  exit 1
fi
if [[ "\${ALAN_CREDENTIAL_KEY_FILE:-}" == "/tmp/leaked-ambient.key" ]]; then
  echo "leaked ambient key file" >&2
  exit 1
fi
printf '{"healthy":true,"environment":{"credential_backend":{"backend_id":"secrets_enc","trust_level":"session_envelope","disclosure":"ok","encrypted_at_rest":true,"shared_with_same_uid_session":false}}}\\n'
`,
  );
  const noLeakRes = runBash(
    verifyScript,
    [
      '--expect-sku',
      'desktop',
      '--allow-no-tpm2',
      '--root',
      desktopNoTpm,
      '--alan-bin',
      leakDetectorAlan,
      '--json',
    ],
    {
      ALAN_CREDENTIAL_KEY_FILE: '/tmp/leaked-ambient.key',
      ALAN_SYSTEMD_CREDS_KEY_MODE: 'leaked_ambient',
    },
  );
  assert.equal(noLeakRes.status, 0, noLeakRes.stdout + noLeakRes.stderr);

  // 1f. Executable 0700 key file fails closed in verify-host.sh
  const keyFilePath = path.join(desktopNoTpm, 'var/lib/alan/credentials/secrets.key');
  fs.chmodSync(keyFilePath, 0o700);
  const execKeyVerify = runBash(verifyScript, [
    '--expect-sku',
    'desktop',
    '--allow-no-tpm2',
    '--root',
    desktopNoTpm,
    '--json',
  ]);
  assert.notEqual(execKeyVerify.status, 0, 'executable 0700 key file must fail closed in verify-host.sh');
  fs.chmodSync(keyFilePath, 0o600);

  // 1g. Relative '..' path in credential.env ALAN_CREDENTIAL_KEY_FILE fails closed
  const credEnvPath = path.join(desktopNoTpm, 'etc/alan-os/credential.env');
  const origCredEnv = fs.readFileSync(credEnvPath, 'utf8');
  fs.writeFileSync(
    credEnvPath,
    origCredEnv.replace(
      /^ALAN_CREDENTIAL_KEY_FILE=.*$/m,
      'ALAN_CREDENTIAL_KEY_FILE=/var/lib/alan/credentials/../credentials/secrets.key',
    ),
  );
  const relPathVerify = runBash(verifyScript, [
    '--expect-sku',
    'desktop',
    '--allow-no-tpm2',
    '--root',
    desktopNoTpm,
    '--json',
  ]);
  assert.notEqual(relPathVerify.status, 0, 'relative .. segment in ALAN_CREDENTIAL_KEY_FILE must fail closed');
  const relPathJson = JSON.parse(relPathVerify.stdout);
  assert.equal(relPathJson.checks.find((c) => c.name === 'credential_and_tpm2_posture')?.status, 'FAIL');
  fs.writeFileSync(credEnvPath, origCredEnv);

  // 1h. verify-host.sh must never use `krunvm list` shortcut for 16K KVM and must handle composefs overlay-on-btrfs fail-closed
  const verifyScriptText = fs.readFileSync(verifyScript, 'utf8');
  assert.doesNotMatch(verifyScriptText, /krunvm\s+list/);
  assert.match(verifyScriptText, /root_fstype" == "overlay"/);
  assert.match(verifyScriptText, /var_fstype="\$\(detect_fstype \/var\)"/);
  assert.match(verifyScriptText, /overlay root without btrfs backing storage/);

  // 2. TPM2 workstation staged host (4K pages) passes WITHOUT --allow-no-tpm2 and reports libkrun_kvm_16k=SKIP
  const wsTpm = path.join(tmp, 'verify-ws-tpm');
  fs.mkdirSync(path.join(wsTpm, 'dev'), { recursive: true });
  fs.writeFileSync(path.join(wsTpm, 'dev', 'tpmrm0'), '');
  const asm2 = runBash(assembleScript, [
    '--sku',
    'workstation',
    '--mode',
    'host',
    '--tpm2',
    'required',
    '--root',
    wsTpm,
    '--skip-packages',
    '--local-alan-bin',
    mockTpmAlan,
  ]);
  assert.equal(asm2.status, 0, asm2.stdout + asm2.stderr);
  const wsAsmEnv = path.join(wsTpm, 'etc/alan-os/assembly.env');
  fs.writeFileSync(
    wsAsmEnv,
    fs.readFileSync(wsAsmEnv, 'utf8').replace(/^ALAN_OS_PAGESIZE=.*$/m, 'ALAN_OS_PAGESIZE=4096'),
  );
  const wsVerify = runBash(verifyScript, [
    '--expect-sku',
    'workstation',
    '--check-16k-pages',
    '--root',
    wsTpm,
    '--json',
  ]);
  assert.equal(wsVerify.status, 0, wsVerify.stdout + wsVerify.stderr);
  const wsJson = JSON.parse(wsVerify.stdout);
  const wsChecks = Object.fromEntries(wsJson.checks.map((c) => [c.name, c]));
  assert.equal(wsChecks.sku_units.status, 'PASS');
  assert.equal(wsChecks.credential_and_tpm2_posture.status, 'PASS');
  assert.match(wsChecks.credential_and_tpm2_posture.detail, /doctor=verified\(systemd_creds\/hardware_sealed\)/);
  assert.equal(wsChecks.pagesize_16k.status, 'SKIP');
  assert.equal(wsChecks.libkrun_kvm_16k.status, 'SKIP');

  // 3. Staged image root with an illegally baked secrets.key -> MUST FAIL CLOSED
  const badImageRoot = path.join(tmp, 'verify-bad-image');
  fs.mkdirSync(badImageRoot, { recursive: true });
  const asm3 = runBash(assembleScript, [
    '--sku',
    'workstation',
    '--mode',
    'image',
    '--tpm2',
    'auto',
    '--root',
    badImageRoot,
    '--skip-packages',
  ]);
  assert.equal(asm3.status, 0, asm3.stdout + asm3.stderr);
  fs.mkdirSync(path.join(badImageRoot, 'var/lib/alan/credentials'), { recursive: true, mode: 0o700 });
  fs.writeFileSync(path.join(badImageRoot, 'var/lib/alan/credentials/secrets.key'), '0'.repeat(48), { mode: 0o600 });
  const badImgVerify = runBash(verifyScript, ['--expect-sku', 'workstation', '--root', badImageRoot, '--json']);
  assert.notEqual(badImgVerify.status, 0, 'baked secrets.key in --mode image root must fail closed');
  const badImgJson = JSON.parse(badImgVerify.stdout);
  assert.equal(badImgJson.checks.find((c) => c.name === 'no_baked_image_key')?.status, 'FAIL');

  // 4. TPM2-equipped host explicitly configured with --tpm2 disabled honors SessionEnvelope with --allow-no-tpm2
  const tpmDisabledRoot = path.join(tmp, 'verify-tpm-present-disabled');
  fs.mkdirSync(path.join(tpmDisabledRoot, 'dev'), { recursive: true });
  fs.writeFileSync(path.join(tpmDisabledRoot, 'dev', 'tpmrm0'), '');
  const asm4 = runBash(assembleScript, [
    '--sku',
    'desktop',
    '--mode',
    'host',
    '--tpm2',
    'disabled',
    '--root',
    tpmDisabledRoot,
    '--skip-packages',
    '--local-alan-bin',
    mockEnvelopeAlan,
    '--local-alan-gui-bin',
    fakeGui,
  ]);
  assert.equal(asm4.status, 0, asm4.stdout + asm4.stderr);

  const disabledWithoutFlag = runBash(verifyScript, [
    '--expect-sku',
    'desktop',
    '--root',
    tpmDisabledRoot,
    '--json',
  ]);
  assert.notEqual(
    disabledWithoutFlag.status,
    0,
    '--tpm2 disabled on a TPM2-equipped host must fail without --allow-no-tpm2',
  );

  const disabledWithFlag = runBash(verifyScript, [
    '--expect-sku',
    'desktop',
    '--allow-no-tpm2',
    '--root',
    tpmDisabledRoot,
    '--json',
  ]);
  assert.equal(disabledWithFlag.status, 0, disabledWithFlag.stdout + disabledWithFlag.stderr);
  const disabledJson = JSON.parse(disabledWithFlag.stdout);
  const disabledCred = disabledJson.checks.find((c) => c.name === 'credential_and_tpm2_posture');
  assert.equal(disabledCred?.status, 'PASS');
  assert.match(disabledCred.detail, /policy=disabled/);
  assert.match(disabledCred.detail, /doctor=verified\(secrets_enc\/session_envelope\)/);

  // 5. No-TPM2 desktop with unreadable system key passes when per-user override credential.env + 0600 key is enrolled
  const userHome = path.join(tmp, 'desktop-user-home');
  const userCredEnv = path.join(userHome, '.config', 'alan-os', 'credential.env');
  const userKeyFile = path.join(userHome, '.config', 'alan-os', 'secrets.key');
  const userEnroll = runBash(enrollScript, [
    '--tpm2-mode',
    'disabled',
    '--credential-env',
    userCredEnv,
    '--key-file',
    userKeyFile,
  ]);
  assert.equal(userEnroll.status, 0, userEnroll.stdout + userEnroll.stderr);

  // Simulate non-root desktop user unable to traverse 0700 alan:alan /var/lib/alan/credentials/secrets.key
  fs.rmSync(path.join(desktopNoTpm, 'var/lib/alan/credentials/secrets.key'));
  const userKeyCheckerAlan = makeFakeBin(
    binSrc,
    'alan-user-key-check',
    `#!/usr/bin/env bash
set -euo pipefail
if [[ "\${ALAN_CREDENTIAL_KEY_FILE:-}" != ${JSON.stringify(userKeyFile)} ]]; then
  echo "expected user key file, got \${ALAN_CREDENTIAL_KEY_FILE:-unset}" >&2
  exit 1
fi
printf '{"healthy":true,"environment":{"credential_backend":{"backend_id":"secrets_enc","trust_level":"session_envelope","disclosure":"ok","encrypted_at_rest":true,"shared_with_same_uid_session":false}}}\\n'
`,
  );
  const userOverridePass = runBash(verifyScript, [
    '--expect-sku',
    'desktop',
    '--allow-no-tpm2',
    '--root',
    desktopNoTpm,
    '--user-credential-env',
    userCredEnv,
    '--alan-bin',
    userKeyCheckerAlan,
    '--json',
  ]);
  assert.equal(userOverridePass.status, 0, userOverridePass.stdout + userOverridePass.stderr);
  const userOverrideJson = JSON.parse(userOverridePass.stdout);
  const userOverrideCred = userOverrideJson.checks.find(
    (c) => c.name === 'credential_and_tpm2_posture',
  );
  assert.equal(userOverrideCred?.status, 'PASS');
  assert.match(userOverrideCred.detail, /source=user/);
  assert.match(userOverrideCred.detail, /doctor=verified\(secrets_enc\/session_envelope\)/);

  // Symlinked --user-credential-env must fail closed
  const symUserOverride = path.join(tmp, 'symlink-user-cred.env');
  fs.symlinkSync(userCredEnv, symUserOverride);
  const symUserRes = runBash(verifyScript, [
    '--expect-sku',
    'desktop',
    '--allow-no-tpm2',
    '--root',
    desktopNoTpm,
    '--user-credential-env',
    symUserOverride,
    '--json',
  ]);
  assert.notEqual(symUserRes.status, 0, 'symlinked --user-credential-env must fail closed');
  const symUserJson = JSON.parse(symUserRes.stdout);
  assert.equal(
    symUserJson.checks.find((c) => c.name === 'credential_and_tpm2_posture')?.status,
    'FAIL',
  );
});

test('init-workstation-config.sh writes strict 0600 Host Store/workstation.toml without overwriting or following symlinks', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-init-ws-');

  // 1. Desktop profile creates ~/Projects, ~/Documents, ~/Notes and structurally allowlists all three
  const desktopHome = path.join(tmp, 'desktop-home');
  fs.mkdirSync(desktopHome, { recursive: true });
  const deskRes = runBash(initWorkstationScript, [
    '--profile',
    'desktop',
    '--home',
    desktopHome,
  ]);
  assert.equal(deskRes.status, 0, deskRes.stdout + deskRes.stderr);
  for (const sub of ['Projects', 'Documents', 'Notes']) {
    assert.equal(fs.statSync(path.join(desktopHome, sub)).isDirectory(), true);
  }
  const deskTomlPath = path.join(desktopHome, '.local/share/Alan/Host Store/workstation.toml');
  assert.equal(fs.statSync(deskTomlPath).mode & 0o7777, 0o600);
  const deskLines = fs
    .readFileSync(deskTomlPath, 'utf8')
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l && !l.startsWith('#'));
  assert.deepEqual(deskLines, [
    '[read_root]',
    'enabled = true',
    'allowed_subpaths = ["Projects", "Documents", "Notes"]',
  ]);

  // Idempotency: existing workstation.toml is never overwritten
  const customToml = '[read_root]\nenabled = true\npath = "~/Documents"\n';
  fs.writeFileSync(deskTomlPath, customToml, { mode: 0o600 });
  const rerunDesk = runBash(initWorkstationScript, [
    '--profile',
    'desktop',
    '--home',
    desktopHome,
  ]);
  assert.equal(rerunDesk.status, 0, rerunDesk.stdout + rerunDesk.stderr);
  assert.equal(fs.readFileSync(deskTomlPath, 'utf8'), customToml);

  // 2. Workstation profile narrows read_root to <home>/workspace (never /var/lib/alan root)
  const wsHome = path.join(tmp, 'ws-home');
  const wsData = path.join(wsHome, 'data');
  fs.mkdirSync(wsHome, { recursive: true });
  const wsRes = runBash(initWorkstationScript, [
    '--profile',
    'workstation',
    '--home',
    wsHome,
    '--xdg-data-home',
    wsData,
  ]);
  assert.equal(wsRes.status, 0, wsRes.stdout + wsRes.stderr);
  assert.equal(fs.statSync(path.join(wsHome, 'workspace')).mode & 0o7777, 0o700);
  const wsTomlPath = path.join(wsData, 'Alan/Host Store/workstation.toml');
  assert.equal(fs.statSync(wsTomlPath).mode & 0o7777, 0o600);
  const wsLines = fs
    .readFileSync(wsTomlPath, 'utf8')
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l && !l.startsWith('#'));
  assert.deepEqual(wsLines, [
    '[read_root]',
    'enabled = true',
    `path = "${path.join(wsHome, 'workspace')}"`,
  ]);

  // 3. Symlinked workstation.toml fails closed
  const symHome = path.join(tmp, 'sym-home');
  const symStore = path.join(symHome, '.local/share/Alan/Host Store');
  fs.mkdirSync(symStore, { recursive: true });
  const outsideTarget = path.join(tmp, 'outside.toml');
  fs.writeFileSync(outsideTarget, 'untouched\n');
  fs.symlinkSync(outsideTarget, path.join(symStore, 'workstation.toml'));
  const symFail = runBash(initWorkstationScript, [
    '--profile',
    'desktop',
    '--home',
    symHome,
  ]);
  assert.notEqual(symFail.status, 0, 'symlinked workstation.toml must fail closed');
  assert.match(symFail.stderr, /symlinked workstation\.toml/);
  assert.equal(fs.readFileSync(outsideTarget, 'utf8'), 'untouched\n');
});

test('wait-for-sysfs-ready.sh succeeds once compositor sockets bind and fails closed on timeout', async (t) => {
  // Keep Unix socket path short (<104 bytes on macOS)
  const sockDir = fs.mkdtempSync(path.join('/tmp', 'alan-sysfs-wait-'));
  t.after(() => fs.rmSync(sockDir, { recursive: true, force: true }));

  const listenUnix = (sockPath) =>
    new Promise((resolve, reject) => {
      const server = net.createServer();
      server.once('error', reject);
      server.listen(sockPath, () => resolve(server));
    });

  // 1. Timeout when sockets are missing
  const missRes = runBash(waitSysfsScript, [
    '--dir',
    sockDir,
    '--timeout-ms',
    '150',
    '--interval-ms',
    '50',
  ]);
  assert.notEqual(missRes.status, 0, 'missing sockets must fail closed on timeout');
  assert.match(missRes.stderr, /timed out/);

  // 2. Partial readiness (only sys-security.sock) still times out
  const secSock = path.join(sockDir, 'sys-security.sock');
  const winSock = path.join(sockDir, 'sys-win.sock');
  const secServer = await listenUnix(secSock);
  t.after(() => secServer.close());

  const partialRes = runBash(waitSysfsScript, [
    '--dir',
    sockDir,
    '--timeout-ms',
    '150',
    '--interval-ms',
    '50',
  ]);
  assert.notEqual(partialRes.status, 0, 'missing sys-win.sock must still time out');

  // 3. Delayed bind of sys-win.sock wakes waiter and exits 0
  const child = spawn('bash', [waitSysfsScript, '--dir', sockDir, '--timeout-ms', '2000', '--interval-ms', '50'], {
    cwd: repoRoot,
    encoding: 'utf8',
  });
  let winServer = null;
  const timer = setTimeout(async () => {
    winServer = await listenUnix(winSock);
  }, 150);
  t.after(() => {
    clearTimeout(timer);
    if (winServer) winServer.close();
  });

  const code = await new Promise((resolve) => child.on('close', (rc) => resolve(rc)));
  assert.equal(code, 0, 'wait-for-sysfs-ready.sh should exit 0 once both sockets bind');
});

test('with-credential-env.sh and /etc/profile.d/alan-os-credentials.sh propagate policy safely without shell execution', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-cred-env-');
  const sysEnv = path.join(tmp, 'sys-credential.env');
  const userConfigHome = path.join(tmp, 'user-config');
  const userEnvDir = path.join(userConfigHome, 'alan-os');
  const userEnv = path.join(userEnvDir, 'credential.env');
  const pwnMarker = path.join(tmp, 'pwned');
  fs.mkdirSync(userEnvDir, { recursive: true });

  // System policy: TPM2 systemd-creds + non-allowlisted key + shell injection attempt
  fs.writeFileSync(
    sysEnv,
    [
      '# system credential env',
      'ALAN_CREDENTIAL_BACKEND=systemd-creds',
      'ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2',
      'ALAN_OS_TPM2_POSTURE=tpm2_hardware_sealed',
      `UNRELATED_VAR=$(touch ${pwnMarker})`,
      `touch ${pwnMarker}`,
    ].join('\n') + '\n',
  );

  // 1. with-credential-env.sh loads system policy and passes command flags untouched
  const sysOnlyRes = runBash(withCredEnvScript, [
    '--system-env',
    sysEnv,
    '--user-env',
    path.join(tmp, 'nonexistent-user.env'),
    'bash',
    '-c',
    'printf "B=%s|K=%s|M=%s|P=%s|U=%s|ARG=%s\\n" "${ALAN_CREDENTIAL_BACKEND:-}" "${ALAN_CREDENTIAL_KEY_FILE:-}" "${ALAN_SYSTEMD_CREDS_KEY_MODE:-}" "${ALAN_OS_TPM2_POSTURE:-}" "${UNRELATED_VAR:-}" "$1"',
    '--',
    '--config-flag-preserved',
  ]);
  assert.equal(sysOnlyRes.status, 0, sysOnlyRes.stdout + sysOnlyRes.stderr);
  assert.equal(
    sysOnlyRes.stdout.trim(),
    'B=systemd-creds|K=|M=tpm2|P=tpm2_hardware_sealed|U=|ARG=--config-flag-preserved',
  );
  assert.equal(fs.existsSync(pwnMarker), false, 'credential env must never execute shell commands');

  // 2. Per-user override clears stale system ALAN_SYSTEMD_CREDS_KEY_MODE and applies envelope policy
  fs.writeFileSync(
    userEnv,
    [
      'ALAN_CREDENTIAL_BACKEND="envelope"',
      `ALAN_CREDENTIAL_KEY_FILE='${tmp}/secrets.key'`,
      'ALAN_OS_TPM2_POSTURE=absent_session_envelope',
      `LD_PRELOAD=$(touch ${pwnMarker})`,
    ].join('\n') + '\n',
  );
  const overrideRes = runBash(withCredEnvScript, [
    '--system-env',
    sysEnv,
    '--user-env',
    userEnv,
    'bash',
    '-c',
    'printf "B=%s|K=%s|M=%s|P=%s|L=%s\\n" "${ALAN_CREDENTIAL_BACKEND:-}" "${ALAN_CREDENTIAL_KEY_FILE:-}" "${ALAN_SYSTEMD_CREDS_KEY_MODE:-}" "${ALAN_OS_TPM2_POSTURE:-}" "${LD_PRELOAD:-}"',
  ]);
  assert.equal(overrideRes.status, 0, overrideRes.stdout + overrideRes.stderr);
  assert.equal(
    overrideRes.stdout.trim(),
    `B=envelope|K=${tmp}/secrets.key|M=|P=absent_session_envelope|L=`,
  );
  assert.equal(fs.existsSync(pwnMarker), false);

  // 3. Symlinked credential env file fails closed in with-credential-env.sh
  const symEnv = path.join(tmp, 'symlink.env');
  fs.symlinkSync(sysEnv, symEnv);
  const symRes = runBash(withCredEnvScript, ['--system-env', symEnv, 'true']);
  assert.notEqual(symRes.status, 0, 'symlinked credential env must fail closed');
  assert.match(symRes.stderr, /symlinked credential env/);

  // 4. POSIX /etc/profile.d/alan-os-credentials.sh works under sh & bash, clears stale keys, skips symlinks, and never evals
  for (const shellBin of ['sh', 'bash']) {
    const profRes = spawnSync(
      shellBin,
      [
        '-c',
        `. "$1"; printf "B=%s|K=%s|M=%s|P=%s|L=%s\\n" "\${ALAN_CREDENTIAL_BACKEND:-}" "\${ALAN_CREDENTIAL_KEY_FILE:-}" "\${ALAN_SYSTEMD_CREDS_KEY_MODE:-}" "\${ALAN_OS_TPM2_POSTURE:-}" "\${LD_PRELOAD:-}"`,
        '--',
        profileCredScript,
      ],
      {
        env: {
          PATH: process.env.PATH,
          HOME: tmp,
          XDG_CONFIG_HOME: userConfigHome,
          ALAN_CREDENTIAL_BACKEND: 'systemd-creds',
          ALAN_SYSTEMD_CREDS_KEY_MODE: 'tpm2',
        },
        encoding: 'utf8',
      },
    );
    assert.equal(profRes.status, 0, `${shellBin} profile.d failed:\n${profRes.stdout}\n${profRes.stderr}`);
    assert.equal(
      profRes.stdout.trim(),
      `B=envelope|K=${tmp}/secrets.key|M=|P=absent_session_envelope|L=`,
    );
    assert.equal(fs.existsSync(pwnMarker), false);
  }

  // 5. /etc/profile.d/alan-os-credentials.sh skips symlinked user credential.env without killing login shell
  const symUserCfg = path.join(tmp, 'sym-user-cfg');
  fs.mkdirSync(path.join(symUserCfg, 'alan-os'), { recursive: true });
  fs.symlinkSync(userEnv, path.join(symUserCfg, 'alan-os', 'credential.env'));
  const profSymRes = spawnSync(
    'sh',
    [
      '-c',
      '. "$1"; printf "B=%s\\n" "${ALAN_CREDENTIAL_BACKEND:-}"',
      '--',
      profileCredScript,
    ],
    {
      env: {
        PATH: process.env.PATH,
        HOME: tmp,
        XDG_CONFIG_HOME: symUserCfg,
      },
      encoding: 'utf8',
    },
  );
  assert.equal(profSymRes.status, 0, 'profile.d must not kill login shell on symlink');
  assert.equal(profSymRes.stdout.trim(), 'B=');

  // 6. Partial credential.env omitting ALAN_OS_TPM2_POSTURE must succeed under set -e in both scripts
  const partialCfgHome = path.join(tmp, 'partial-cfg');
  fs.mkdirSync(path.join(partialCfgHome, 'alan-os'), { recursive: true });
  const partialEnv = path.join(partialCfgHome, 'alan-os', 'credential.env');
  fs.writeFileSync(
    partialEnv,
    `ALAN_CREDENTIAL_BACKEND=envelope\nALAN_CREDENTIAL_KEY_FILE=${tmp}/partial.key\n`,
  );
  const partialWrapper = runBash(withCredEnvScript, [
    '--system-env',
    partialEnv,
    '--user-env',
    path.join(tmp, 'missing.env'),
    'bash',
    '-c',
    'printf "B=%s|K=%s|P=%s\\n" "${ALAN_CREDENTIAL_BACKEND:-}" "${ALAN_CREDENTIAL_KEY_FILE:-}" "${ALAN_OS_TPM2_POSTURE:-}"',
  ]);
  assert.equal(partialWrapper.status, 0, partialWrapper.stdout + partialWrapper.stderr);
  assert.equal(partialWrapper.stdout.trim(), `B=envelope|K=${tmp}/partial.key|P=`);

  const partialProfile = spawnSync(
    'sh',
    [
      '-e',
      '-c',
      '. "$1"; printf "B=%s|K=%s|P=%s\\n" "${ALAN_CREDENTIAL_BACKEND:-}" "${ALAN_CREDENTIAL_KEY_FILE:-}" "${ALAN_OS_TPM2_POSTURE:-}"',
      '--',
      profileCredScript,
    ],
    {
      env: {
        PATH: process.env.PATH,
        HOME: tmp,
        XDG_CONFIG_HOME: partialCfgHome,
      },
      encoding: 'utf8',
    },
  );
  assert.equal(partialProfile.status, 0, partialProfile.stdout + partialProfile.stderr);
  assert.equal(partialProfile.stdout.trim(), `B=envelope|K=${tmp}/partial.key|P=`);
});

test('verify-host.sh --luks-device and enroll-disk-and-creds.sh --unlock-key-file enforce LUKS2 + recovery + TPM2 PCR 7 fail-closed', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-luks-');
  const binDir = path.join(tmp, 'bins');
  fs.mkdirSync(binDir, { recursive: true });

  // Dry-run with --unlock-key-file passes it to systemd-cryptenroll cleanly
  const passFile = path.join(tmp, 'luks.pass');
  fs.writeFileSync(passFile, 'dummy-pass', { mode: 0o600 });
  const dryUnlock = runBash(enrollScript, [
    '--tpm2-mode',
    'disabled',
    '--luks-device',
    '/dev/loop9',
    '--unlock-key-file',
    passFile,
    '--dry-run',
  ]);
  assert.equal(dryUnlock.status, 0, dryUnlock.stdout + dryUnlock.stderr);
  assert.match(dryUnlock.stdout, new RegExp(`systemd-cryptenroll --unlock-key-file=${passFile.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} --recovery-key /dev/loop9`));

  // Stage a No-TPM2 desktop root and a TPM2-required workstation root
  const mockEnvAlan = makeMockAlanDoctor(binDir, 'alan-env', {
    backendId: 'secrets_enc',
    trustLevel: 'session_envelope',
  });
  const mockTpmAlan = makeMockAlanDoctor(binDir, 'alan-tpm', {
    backendId: 'systemd_creds',
    trustLevel: 'hardware_sealed',
  });

  const noTpmRoot = path.join(tmp, 'root-notpm');
  fs.mkdirSync(noTpmRoot, { recursive: true });
  assert.equal(
    runBash(assembleScript, [
      '--sku',
      'desktop',
      '--mode',
      'host',
      '--tpm2',
      'disabled',
      '--root',
      noTpmRoot,
      '--skip-packages',
      '--local-alan-bin',
      mockEnvAlan,
    ]).status,
    0,
  );

  const tpmReqRoot = path.join(tmp, 'root-tpm-req');
  fs.mkdirSync(path.join(tpmReqRoot, 'dev'), { recursive: true });
  fs.writeFileSync(path.join(tpmReqRoot, 'dev', 'tpmrm0'), '');
  assert.equal(
    runBash(assembleScript, [
      '--sku',
      'workstation',
      '--mode',
      'host',
      '--tpm2',
      'required',
      '--root',
      tpmReqRoot,
      '--skip-packages',
      '--local-alan-bin',
      mockTpmAlan,
    ]).status,
    0,
  );

  const fakeLuksFile = path.join(tmp, 'luks2.img');
  fs.writeFileSync(fakeLuksFile, 'mock-luks-header');

  const makeMockCryptsetup = (name, dumpText) =>
    makeFakeBin(
      binDir,
      name,
      `#!/usr/bin/env bash
set -euo pipefail
if [[ "\${1:-}" == "luksDump" ]]; then
  cat <<'DUMP'
${dumpText}
DUMP
  exit 0
fi
exit 1
`,
    );

  const csFullTpm = makeMockCryptsetup(
    'cs-full-tpm',
    `LUKS header information
Version:        2
Tokens:
  0: systemd-recovery
\tKeyslot: 1
  1: systemd-tpm2
\ttpm2-hash-pcrs: 7
\ttpm2-pcr-bank: sha256
\tKeyslot: 2`,
  );
  const csRecoveryOnly = makeMockCryptsetup(
    'cs-recovery-only',
    `LUKS header information
Version:        2
Tokens:
  0: systemd-recovery
\tKeyslot: 1`,
  );
  const csNoRecovery = makeMockCryptsetup(
    'cs-no-recovery',
    `LUKS header information
Version:        2
Tokens:
  0: systemd-tpm2
\ttpm2-hash-pcrs: 7
\tKeyslot: 1`,
  );
  const csWrongPcr = makeMockCryptsetup(
    'cs-wrong-pcr',
    `LUKS header information
Version:        2
Tokens:
  0: systemd-recovery
\tKeyslot: 1
  1: systemd-tpm2
\ttpm2-hash-pcrs: 0+17
\tKeyslot: 2`,
  );
  const csMultiPcr7 = makeMockCryptsetup(
    'cs-multi-pcr7',
    `LUKS header information
Version:        2
Tokens:
  0: systemd-recovery
\tKeyslot: 1
  1: systemd-tpm2
\ttpm2-hash-pcrs: 0+7
\tKeyslot: 2`,
  );
  const csLuks1 = makeMockCryptsetup(
    'cs-luks1',
    `LUKS header information
Version:        1`,
  );

  // 1. TPM2-required host + LUKS2 with recovery + TPM2 PCR 7 (single & multi-PCR 0+7) -> PASS
  for (const csBin of [csFullTpm, csMultiPcr7]) {
    const fullPass = runBash(verifyScript, [
      '--expect-sku',
      'workstation',
      '--root',
      tpmReqRoot,
      '--luks-device',
      fakeLuksFile,
      '--cryptsetup-bin',
      csBin,
      '--json',
    ]);
    assert.equal(fullPass.status, 0, fullPass.stdout + fullPass.stderr);
    assert.equal(
      JSON.parse(fullPass.stdout).checks.find((c) => c.name === 'luks2_enrollment')?.status,
      'PASS',
    );
  }

  // 2. No-TPM2 host + recovery-only LUKS2 -> PASS with --allow-no-tpm2
  const noTpmPass = runBash(verifyScript, [
    '--expect-sku',
    'desktop',
    '--allow-no-tpm2',
    '--root',
    noTpmRoot,
    '--luks-device',
    fakeLuksFile,
    '--cryptsetup-bin',
    csRecoveryOnly,
    '--json',
  ]);
  assert.equal(noTpmPass.status, 0, noTpmPass.stdout + noTpmPass.stderr);
  const noTpmLuksCheck = JSON.parse(noTpmPass.stdout).checks.find((c) => c.name === 'luks2_enrollment');
  assert.equal(noTpmLuksCheck?.status, 'PASS');
  assert.match(noTpmLuksCheck.detail, /systemd-tpm2=absent/);

  // 3. TPM2-required host + recovery-only LUKS2 -> FAIL CLOSED even if --allow-no-tpm2 is passed
  const reqMissingTpmSlot = runBash(verifyScript, [
    '--expect-sku',
    'workstation',
    '--allow-no-tpm2',
    '--root',
    tpmReqRoot,
    '--luks-device',
    fakeLuksFile,
    '--cryptsetup-bin',
    csRecoveryOnly,
    '--json',
  ]);
  assert.notEqual(reqMissingTpmSlot.status, 0);
  assert.equal(
    JSON.parse(reqMissingTpmSlot.stdout).checks.find((c) => c.name === 'luks2_enrollment')?.status,
    'FAIL',
  );

  // 4. Missing systemd-recovery, wrong PCR, and LUKS1 all FAIL CLOSED
  for (const [label, bin, root, extra] of [
    ['missing recovery token', csNoRecovery, noTpmRoot, ['--expect-sku', 'desktop', '--allow-no-tpm2']],
    ['wrong PCR (0 instead of 7)', csWrongPcr, tpmReqRoot, ['--expect-sku', 'workstation']],
    ['LUKS1 instead of LUKS2', csLuks1, noTpmRoot, ['--expect-sku', 'desktop', '--allow-no-tpm2']],
  ]) {
    const res = runBash(verifyScript, [
      ...extra,
      '--root',
      root,
      '--luks-device',
      fakeLuksFile,
      '--cryptsetup-bin',
      bin,
      '--json',
    ]);
    assert.notEqual(res.status, 0, `${label} must fail closed`);
    assert.equal(
      JSON.parse(res.stdout).checks.find((c) => c.name === 'luks2_enrollment')?.status,
      'FAIL',
      `${label} must mark luks2_enrollment=FAIL`,
    );
  }
});

test('verify-bootc-update-rollback.sh supports --dry-run and verifies atomic switch, upgrade, rollback, and fail-closed mismatches', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-bootc-verify-');
  const binDir = path.join(tmp, 'bins');
  fs.mkdirSync(binDir, { recursive: true });

  // 1. --dry-run works safely without mutating state or requiring live bootc
  const dryState = path.join(tmp, 'dry-state.env');
  const dryRes = runBash(verifyBootcScript, [
    '--mode',
    'host',
    '--target-image',
    'ghcr.io/thinksmart-systems/alan-os-desktop:latest',
    '--state-file',
    dryState,
    '--dry-run',
    '--json',
  ]);
  assert.equal(dryRes.status, 0, dryRes.stdout + dryRes.stderr);
  const dryJson = JSON.parse(dryRes.stdout);
  assert.equal(dryJson.overall, 'PASS');
  assert.equal(dryJson.dry_run, true);
  assert.equal(dryJson.phase, 'stage-switch');
  assert.equal(fs.existsSync(dryState), false, '--dry-run must never write state file');

  // 2. --mode inspect rejects mutating phases fail-closed
  const inspectReject = runBash(verifyBootcScript, [
    '--mode',
    'inspect',
    '--phase',
    'stage-switch',
    '--target-image',
    'ghcr.io/thinksmart-systems/alan-os-desktop:latest',
  ]);
  assert.notEqual(inspectReject.status, 0);
  assert.match(inspectReject.stderr, /only permits read-only --phase status/);

  // 3. Full mock bootc A/B lifecycle: stage-switch -> reboot -> verify-updated -> stage-rollback -> reboot -> verify-rolled-back
  const mockStatusFile = path.join(tmp, 'bootc-status.json');
  const stateDir = path.join(tmp, 'sticky-state-dir');
  fs.mkdirSync(stateDir);
  fs.chmodSync(stateDir, 0o1777);
  const stateFile = path.join(stateDir, 'bootc-verify.env');
  const digestV1 = 'sha256:1111111111111111111111111111111111111111111111111111111111111111';
  const digestV2 = 'sha256:2222222222222222222222222222222222222222222222222222222222222222';
  const imgV1 = '10.0.2.2:5000/alan-os-workstation:v1';
  const imgV2 = '10.0.2.2:5000/alan-os-workstation:v2';

  const writeMockStatus = ({ booted, staged = null, rollback = null, rollbackQueued = false }) => {
    fs.writeFileSync(
      mockStatusFile,
      JSON.stringify({
        status: {
          booted: booted ? { image: { image: { image: booted.image }, imageDigest: booted.digest } } : null,
          staged: staged ? { image: { image: { image: staged.image }, imageDigest: staged.digest } } : null,
          rollback: rollback ? { image: { image: { image: rollback.image }, imageDigest: rollback.digest } } : null,
          rollbackQueued,
        },
      }),
    );
  };

  const mockBootc = makeFakeBin(
    binDir,
    'bootc',
    `#!/usr/bin/env bash
set -euo pipefail
case "\${1:-}" in
  status)
    cat ${JSON.stringify(mockStatusFile)}
    ;;
  switch)
    target="\${2:?missing target}"
    if [[ "\${MOCK_SAME_DIGEST:-0}" == "1" ]]; then
      staged_dig=${JSON.stringify(digestV1)}
    else
      staged_dig=${JSON.stringify(digestV2)}
    fi
    printf '{"status":{"booted":{"image":{"image":{"image":"%s"},"imageDigest":"%s"}},"staged":{"image":{"image":{"image":"%s"},"imageDigest":"%s"}},"rollback":null,"rollbackQueued":false}}\\n' \
      ${JSON.stringify(imgV1)} ${JSON.stringify(digestV1)} "$target" "$staged_dig" >${JSON.stringify(mockStatusFile)}
    ;;
  rollback)
    if [[ "\${MOCK_NOOP_ROLLBACK:-0}" == "1" ]]; then
      exit 0
    fi
    printf '{"status":{"booted":{"image":{"image":{"image":"%s"},"imageDigest":"%s"}},"staged":null,"rollback":{"image":{"image":{"image":"%s"},"imageDigest":"%s"}},"rollbackQueued":true}}\\n' \
      ${JSON.stringify(imgV2)} ${JSON.stringify(digestV2)} ${JSON.stringify(imgV1)} ${JSON.stringify(digestV1)} >${JSON.stringify(mockStatusFile)}
    ;;
  *)
    exit 1
    ;;
esac
`,
  );
  const mockVerifyHost = makeFakeBin(
    binDir,
    'verify-host.sh',
    '#!/usr/bin/env bash\nprintf \'{"overall":"PASS","checks":[]}\\n\'\n',
  );

  // 3a. Fail closed if staged digest == booted digest
  writeMockStatus({ booted: { image: imgV1, digest: digestV1 } });
  const sameDigestRes = runBash(
    verifyBootcScript,
    [
      '--mode',
      'host',
      '--phase',
      'stage-switch',
      '--target-image',
      imgV2,
      '--state-file',
      stateFile,
      '--bootc-bin',
      mockBootc,
      '--verify-host-bin',
      mockVerifyHost,
      '--json',
    ],
    { MOCK_SAME_DIGEST: '1' },
  );
  assert.notEqual(sameDigestRes.status, 0, 'identical staged and booted digest must fail closed');
  assert.equal(JSON.parse(sameDigestRes.stdout).overall, 'FAIL');

  // 3b. Valid stage-switch v1 -> v2
  writeMockStatus({ booted: { image: imgV1, digest: digestV1 } });
  const stageRes = runBash(verifyBootcScript, [
    '--mode',
    'host',
    '--phase',
    'stage-switch',
    '--target-image',
    imgV2,
    '--state-file',
    stateFile,
    '--bootc-bin',
    mockBootc,
    '--verify-host-bin',
    mockVerifyHost,
    '--json',
  ]);
  assert.equal(stageRes.status, 0, stageRes.stdout + stageRes.stderr);
  assert.equal(JSON.parse(stageRes.stdout).overall, 'PASS');
  assert.equal(fs.statSync(stateFile).mode & 0o7777, 0o600);
  assert.equal(
    fs.statSync(stateDir).mode & 0o7777,
    0o1777,
    'write_state_file must preserve existing directory permissions (e.g. /var/tmp 1777)',
  );

  // 3c. Post-reboot verify-updated fails closed if still booted on v1
  writeMockStatus({ booted: { image: imgV1, digest: digestV1 } });
  const wrongBootRes = runBash(verifyBootcScript, [
    '--mode',
    'host',
    '--phase',
    'verify-updated',
    '--state-file',
    stateFile,
    '--bootc-bin',
    mockBootc,
    '--verify-host-bin',
    mockVerifyHost,
    '--json',
  ]);
  assert.notEqual(wrongBootRes.status, 0, 'verify-updated must fail when booted digest did not advance');

  // 3d. Post-reboot verify-updated PASSES when booted == v2 and rollback == v1
  writeMockStatus({
    booted: { image: imgV2, digest: digestV2 },
    rollback: { image: imgV1, digest: digestV1 },
  });
  const updatedRes = runBash(verifyBootcScript, [
    '--mode',
    'host',
    '--phase',
    'verify-updated',
    '--state-file',
    stateFile,
    '--bootc-bin',
    mockBootc,
    '--verify-host-bin',
    mockVerifyHost,
    '--json',
  ]);
  assert.equal(updatedRes.status, 0, updatedRes.stdout + updatedRes.stderr);
  assert.equal(JSON.parse(updatedRes.stdout).overall, 'PASS');

  // 3e-0. No-op rollback (rollbackQueued=false, staged=null) must FAIL CLOSED
  const rbNoopRes = runBash(
    verifyBootcScript,
    [
      '--mode',
      'host',
      '--phase',
      'stage-rollback',
      '--state-file',
      stateFile,
      '--bootc-bin',
      mockBootc,
      '--verify-host-bin',
      mockVerifyHost,
      '--skip-verify-host',
      '--json',
    ],
    { MOCK_NOOP_ROLLBACK: '1' },
  );
  assert.notEqual(rbNoopRes.status, 0, 'no-op bootc rollback must fail closed');
  assert.equal(
    JSON.parse(rbNoopRes.stdout).checks.find((c) => c.name === 'bootc_rollback_stage')?.status,
    'FAIL',
  );

  // 3e. stage-rollback queues rollback toward v1
  const rbStageRes = runBash(verifyBootcScript, [
    '--mode',
    'host',
    '--phase',
    'stage-rollback',
    '--state-file',
    stateFile,
    '--bootc-bin',
    mockBootc,
    '--verify-host-bin',
    mockVerifyHost,
    '--skip-verify-host',
    '--json',
  ]);
  assert.equal(rbStageRes.status, 0, rbStageRes.stdout + rbStageRes.stderr);
  const rbStageJson = JSON.parse(rbStageRes.stdout);
  assert.equal(rbStageJson.overall, 'PASS');
  assert.equal(rbStageJson.rollback.queued, true);

  // 3f. Post-rollback reboot verify-rolled-back PASSES when booted == v1
  writeMockStatus({
    booted: { image: imgV1, digest: digestV1 },
    rollback: { image: imgV2, digest: digestV2 },
  });
  const rbDoneRes = runBash(verifyBootcScript, [
    '--mode',
    'host',
    '--phase',
    'verify-rolled-back',
    '--state-file',
    stateFile,
    '--bootc-bin',
    mockBootc,
    '--verify-host-bin',
    mockVerifyHost,
    '--json',
  ]);
  assert.equal(rbDoneRes.status, 0, rbDoneRes.stdout + rbDoneRes.stderr);
  assert.equal(JSON.parse(rbDoneRes.stdout).overall, 'PASS');
});

test('dual-session compositor assembly (--compositor, --local-alan-comp-bin) and start-session.sh prevent socket races and fail closed', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-dual-session-');
  const binSrc = path.join(tmp, 'bins');
  fs.mkdirSync(binSrc, { recursive: true });
  const fakeAlan = makeFakeBin(binSrc, 'alan', '#!/usr/bin/env bash\necho alan\n');
  const fakeGui = makeFakeBin(binSrc, 'alan-gui', '#!/usr/bin/env bash\necho alan-gui\n');
  const fakeComp = makeFakeBin(
    binSrc,
    'alan-comp',
    `#!/usr/bin/env bash
set -euo pipefail
printf 'COMP_ARGS=%s|DESK=%s|TYPE=%s|NIRI=%s|SYSFS=%s|CRED=%s\\n' \
  "$*" "\${XDG_CURRENT_DESKTOP:-}" "\${XDG_SESSION_TYPE:-}" "\${NIRI_SOCKET:-}" "\${ALAN_SYSFS_DIR:-}" "\${ALAN_CREDENTIAL_BACKEND:-}"
`,
  );
  const fakeNiri = makeFakeBin(
    binSrc,
    'niri',
    `#!/usr/bin/env bash
set -euo pipefail
printf 'NIRI_ARGS=%s|DESK=%s|TYPE=%s|CRED=%s\\n' \
  "$*" "\${XDG_CURRENT_DESKTOP:-}" "\${XDG_SESSION_TYPE:-}" "\${ALAN_CREDENTIAL_BACKEND:-}"
`,
  );

  // 1. --compositor alan-comp + --local-alan-comp-bin installs immutable /usr/bin/alan-comp, updates greetd --cmd from SSOT template, and removes legacy alan-sys-compositor.service wants symlink
  const compRoot = path.join(tmp, 'desktop-comp');
  const legacyWantsDir = path.join(compRoot, 'etc/systemd/user/graphical-session.target.wants');
  fs.mkdirSync(legacyWantsDir, { recursive: true });
  fs.symlinkSync(
    '/usr/lib/systemd/user/alan-sys-compositor.service',
    path.join(legacyWantsDir, 'alan-sys-compositor.service'),
  );

  const asmComp = runBash(assembleScript, [
    '--sku',
    'desktop',
    '--mode',
    'image',
    '--compositor',
    'alan-comp',
    '--root',
    compRoot,
    '--skip-packages',
    '--local-alan-bin',
    fakeAlan,
    '--local-alan-gui-bin',
    fakeGui,
    '--local-alan-comp-bin',
    fakeComp,
  ]);
  assert.equal(asmComp.status, 0, asmComp.stdout + asmComp.stderr);
  assert.equal(fs.statSync(path.join(compRoot, 'usr/bin/alan-comp')).mode & 0o777, 0o755);
  assert.equal(
    fs.existsSync(path.join(compRoot, 'usr/local/bin/alan-comp')),
    false,
    'bootc immutable install must place alan-comp in /usr/bin/alan-comp, not /usr/local/bin',
  );
  assert.equal(
    fs.existsSync(path.join(legacyWantsDir, 'alan-sys-compositor.service')),
    false,
    're-assembling desktop must remove legacy alan-sys-compositor.service wants symlink',
  );
  assert.match(
    fs.readFileSync(path.join(compRoot, 'etc/alan-os/assembly.env'), 'utf8'),
    /^ALAN_OS_DEFAULT_COMPOSITOR=alan-comp$/m,
  );
  assert.match(
    fs.readFileSync(path.join(compRoot, 'etc/greetd/config.toml'), 'utf8'),
    /--cmd '\/usr\/libexec\/alan-os\/start-session\.sh alan-comp'/,
  );
  assert.match(
    fs.readFileSync(path.join(compRoot, 'usr/lib/systemd/user-preset/80-alan-os.preset'), 'utf8'),
    /^disable alan-sys-compositor\.service$/m,
  );

  // verify-host.sh --image-check passes for --compositor alan-comp
  const verifyCompOk = runBash(verifyScript, [
    '--image-check',
    '--expect-sku',
    'desktop',
    '--root',
    compRoot,
    '--json',
  ]);
  assert.equal(verifyCompOk.status, 0, verifyCompOk.stdout + verifyCompOk.stderr);

  // Manually re-adding alan-sys-compositor.service to graphical-session.target.wants must FAIL CLOSED in verify-host.sh
  fs.symlinkSync(
    '/usr/lib/systemd/user/alan-sys-compositor.service',
    path.join(legacyWantsDir, 'alan-sys-compositor.service'),
  );
  const verifyLegacyFail = runBash(verifyScript, [
    '--image-check',
    '--expect-sku',
    'desktop',
    '--root',
    compRoot,
    '--json',
  ]);
  assert.notEqual(verifyLegacyFail.status, 0, 'global alan-sys-compositor.service wants symlink must fail closed');
  assert.equal(
    JSON.parse(verifyLegacyFail.stdout).checks.find((c) => c.name === 'sku_units')?.status,
    'FAIL',
  );

  // 1b. Symlinked etc/greetd/config.toml fails closed during assembly
  const symGreetdRoot = path.join(tmp, 'desktop-sym-greetd');
  fs.mkdirSync(path.join(symGreetdRoot, 'etc/greetd'), { recursive: true });
  const outsideGreetd = path.join(tmp, 'outside-greetd.toml');
  fs.writeFileSync(outsideGreetd, 'untouched\n');
  fs.symlinkSync(outsideGreetd, path.join(symGreetdRoot, 'etc/greetd/config.toml'));
  const symGreetdRes = runBash(assembleScript, [
    '--sku',
    'desktop',
    '--mode',
    'image',
    '--compositor',
    'alan-comp',
    '--root',
    symGreetdRoot,
    '--skip-packages',
  ]);
  assert.notEqual(symGreetdRes.status, 0, 'symlinked etc/greetd/config.toml must fail closed');
  assert.match(symGreetdRes.stderr, /symlinked greetd config/);
  assert.equal(fs.readFileSync(outsideGreetd, 'utf8'), 'untouched\n');

  // 2. Invalid --compositor fails closed; workstation ignores --local-alan-comp-bin
  const badComp = runBash(assembleScript, [
    '--sku',
    'desktop',
    '--mode',
    'image',
    '--compositor',
    'sway',
    '--root',
    path.join(tmp, 'bad-comp'),
    '--skip-packages',
  ]);
  assert.notEqual(badComp.status, 0);
  assert.match(badComp.stderr, /invalid --compositor/);

  const wsRoot = path.join(tmp, 'ws-ignores-comp');
  fs.mkdirSync(wsRoot, { recursive: true });
  const wsRes = runBash(assembleScript, [
    '--sku',
    'workstation',
    '--mode',
    'image',
    '--root',
    wsRoot,
    '--skip-packages',
    '--local-alan-comp-bin',
    fakeComp,
  ]);
  assert.equal(wsRes.status, 0, wsRes.stdout + wsRes.stderr);
  assert.equal(fs.existsSync(path.join(wsRoot, 'usr/bin/alan-comp')), false);
  assert.equal(fs.existsSync(path.join(wsRoot, 'usr/local/bin/alan-comp')), false);

  // 3. start-session.sh runtime behavior
  const credEnv = path.join(tmp, 'cred.env');
  fs.writeFileSync(credEnv, 'ALAN_CREDENTIAL_BACKEND=systemd-creds\nALAN_SYSTEMD_CREDS_KEY_MODE=tpm2\n');
  const testWithCred = makeFakeBin(
    binSrc,
    'with-cred-wrapper',
    `#!/usr/bin/env bash
set -euo pipefail
exec ${JSON.stringify(withCredEnvScript)} --system-env ${JSON.stringify(credEnv)} --user-env ${JSON.stringify(path.join(tmp, 'no-user.env'))} "$@"
`,
  );

  // 3a. Missing alan-comp binary fails closed with clear actionable message
  const missingComp = runBash(startSessionScript, [
    '--alan-comp-bin',
    path.join(tmp, 'missing-alan-comp'),
    '--with-cred-bin',
    testWithCred,
    'alan-comp',
  ]);
  assert.notEqual(missingComp.status, 0, 'missing alan-comp binary must fail closed');
  assert.match(missingComp.stderr, /alan-comp binary is not installed/);
  assert.match(missingComp.stderr, /AlanOS \(niri\)/);

  // 3b. Dry-run works for both niri and alan-comp
  const dryNiri = runBash(startSessionScript, ['--dry-run', 'niri']);
  assert.equal(dryNiri.status, 0, dryNiri.stdout + dryNiri.stderr);
  assert.match(dryNiri.stdout, /session=niri exec:.*with-credential-env\.sh.*\/usr\/bin\/niri --config \/etc\/alan-os\/niri\/config\.kdl/);

  const dryComp = runBash(startSessionScript, [
    '--dry-run',
    '--alan-comp-bin',
    fakeComp,
    'alan-comp',
  ]);
  assert.equal(dryComp.status, 0, dryComp.stdout + dryComp.stderr);
  assert.match(dryComp.stdout, /systemctl --user stop alan-sys-compositor\.service/);
  assert.match(dryComp.stdout, /unset-environment NIRI_SOCKET/);
  assert.match(dryComp.stdout, /--privileged-shell --config \/etc\/alan-os\/alan-comp\.toml/);

  // 3c. Live niri session wraps with credential env and passes /etc/alan-os/niri/config.kdl
  const niriConfig = path.join(deployDir, 'rootfs/etc/alan-os/niri/config.kdl');
  const liveNiri = runBash(startSessionScript, [
    '--niri-bin',
    fakeNiri,
    '--niri-config',
    niriConfig,
    '--with-cred-bin',
    testWithCred,
    'niri',
  ]);
  assert.equal(liveNiri.status, 0, liveNiri.stdout + liveNiri.stderr);
  assert.equal(
    liveNiri.stdout.trim(),
    `NIRI_ARGS=--config ${niriConfig}|DESK=AlanOS:niri|TYPE=wayland|CRED=systemd-creds`,
  );

  // 3d. Live alan-comp session stops stale niri adapter, unsets NIRI_SOCKET, creates 0700 runtime sysfs dir, and execs alan-comp
  const systemctlLog = path.join(tmp, 'systemctl.log');
  const fakeSystemctl = makeFakeBin(
    binSrc,
    'systemctl',
    `#!/usr/bin/env bash
printf '%s\\n' "$*" >>${JSON.stringify(systemctlLog)}
exit 0
`,
  );
  const runtimeDir = path.join(tmp, 'xdg-runtime');
  fs.mkdirSync(runtimeDir, { mode: 0o700 });
  const compConfig = path.join(deployDir, 'rootfs/etc/alan-os/alan-comp.toml');
  const liveComp = runBash(
    startSessionScript,
    [
      '--alan-comp-bin',
      fakeComp,
      '--alan-comp-config',
      compConfig,
      '--with-cred-bin',
      testWithCred,
      '--systemctl-bin',
      fakeSystemctl,
      'alan-comp',
    ],
    {
      XDG_RUNTIME_DIR: runtimeDir,
      NIRI_SOCKET: '/tmp/stale-niri.sock',
      ALAN_SYSFS_DIR: '',
    },
  );
  assert.equal(liveComp.status, 0, liveComp.stdout + liveComp.stderr);
  const scLines = fs.readFileSync(systemctlLog, 'utf8').trim().split(/\r?\n/);
  assert.deepEqual(scLines, [
    '--user stop alan-sys-compositor.service',
    '--user unset-environment NIRI_SOCKET',
  ]);
  assert.equal(fs.statSync(path.join(runtimeDir, 'alan')).mode & 0o7777, 0o700);
  assert.equal(fs.statSync(path.join(runtimeDir, 'alan/sys')).mode & 0o7777, 0o700);
  assert.equal(
    liveComp.stdout.trim(),
    `COMP_ARGS=--privileged-shell --config ${compConfig}|DESK=AlanOS:alan-comp|TYPE=wayland|NIRI=|SYSFS=${path.join(runtimeDir, 'alan/sys')}|CRED=systemd-creds`,
  );

  // 3e. Symlinked $XDG_RUNTIME_DIR/alan/sys fails closed
  const symRuntimeDir = path.join(tmp, 'sym-runtime');
  fs.mkdirSync(path.join(symRuntimeDir, 'alan'), { recursive: true, mode: 0o700 });
  fs.symlinkSync(tmp, path.join(symRuntimeDir, 'alan/sys'));
  const symRuntimeRes = runBash(
    startSessionScript,
    [
      '--alan-comp-bin',
      fakeComp,
      '--alan-comp-config',
      compConfig,
      '--with-cred-bin',
      testWithCred,
      '--systemctl-bin',
      fakeSystemctl,
      'alan-comp',
    ],
    { XDG_RUNTIME_DIR: symRuntimeDir },
  );
  assert.notEqual(symRuntimeRes.status, 0, 'symlinked XDG_RUNTIME_DIR/alan/sys must fail closed');
  assert.match(symRuntimeRes.stderr, /symlinked runtime directory/);
});
