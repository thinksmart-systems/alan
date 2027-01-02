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
const libexec = (name) => path.join(deployDir, 'rootfs', 'usr', 'libexec', 'alan-os', name);

const assembleScript = path.join(deployDir, 'assemble-alan-os.sh');
const verifyScript = path.join(deployDir, 'verify-host.sh');
const verifyBootcScript = path.join(deployDir, 'verify-bootc-update-rollback.sh');
const enrollScript = libexec('enroll-disk-and-creds.sh');
const initWorkstationScript = libexec('init-workstation-config.sh');
const waitSysfsScript = libexec('wait-for-sysfs-ready.sh');
const withCredEnvScript = libexec('with-credential-env.sh');
const startGreeterScript = libexec('start-greeter.sh');
const startSessionScript = libexec('start-session.sh');
const lockSessionScript = libexec('lock-session.sh');
const profileCredScript = path.join(deployDir, 'rootfs', 'etc', 'profile.d', 'alan-os-credentials.sh');
const containerfilePath = path.join(deployDir, 'Containerfile');

const readText = (relPath) => fs.readFileSync(path.join(deployDir, relPath), 'utf8');
const modeOf = (filePath) => fs.statSync(filePath).mode & 0o7777;
const nonCommentLines = (filePath) =>
  fs
    .readFileSync(filePath, 'utf8')
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l.length > 0 && !l.startsWith('#'));

const parseManifest = (relPath) =>
  readText(relPath)
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l.length > 0 && !l.startsWith('#'));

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

function stageTpmNode(rootDir) {
  fs.mkdirSync(path.join(rootDir, 'dev'), { recursive: true });
  fs.writeFileSync(path.join(rootDir, 'dev', 'tpmrm0'), '');
}

function assembleRoot({
  sku,
  mode,
  root,
  tpm2,
  compositor,
  skipPackages = true,
  dryRun = false,
  alanBin,
  guiBin,
  compBin,
  greeterBin,
  autoLoginUser,
  confirmLuksSingleUser = false,
  expectOk = true,
}) {
  fs.mkdirSync(root, { recursive: true });
  const args = ['--sku', sku, '--mode', mode, '--root', root];
  if (tpm2) args.push('--tpm2', tpm2);
  if (compositor) args.push('--compositor', compositor);
  if (skipPackages) args.push('--skip-packages');
  if (dryRun) args.push('--dry-run');
  if (alanBin) args.push('--local-alan-bin', alanBin);
  if (guiBin) args.push('--local-alan-gui-bin', guiBin);
  if (compBin) args.push('--local-alan-comp-bin', compBin);
  if (greeterBin) args.push('--local-alan-greeter-bin', greeterBin);
  if (autoLoginUser) args.push('--auto-login-user', autoLoginUser);
  if (confirmLuksSingleUser) args.push('--confirm-luks-single-user');
  const res = runBash(assembleScript, args);
  if (expectOk) assert.equal(res.status, 0, `assemble failed (${sku}/${mode}):\n${res.stdout}\n${res.stderr}`);
  return res;
}

function verifyHostJson(args, { extraEnv = {}, expectOk } = {}) {
  const res = runBash(verifyScript, [...args, '--json'], extraEnv);
  if (expectOk === true) assert.equal(res.status, 0, res.stdout + res.stderr);
  if (expectOk === false) assert.notEqual(res.status, 0, `expected verify-host failure:\n${res.stdout}`);
  const json = JSON.parse(res.stdout);
  const checks = Object.fromEntries(json.checks.map((c) => [c.name, c]));
  return { res, json, checks };
}

function assertMatches(text, patterns, label = '') {
  for (const re of patterns) assert.match(text, re, label);
}

function assertNoMatches(text, patterns, label = '') {
  for (const re of patterns) assert.doesNotMatch(text, re, label);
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
    startGreeterScript,
    startSessionScript,
    lockSessionScript,
  ]) {
    assert.notEqual(fs.statSync(script).mode & 0o111, 0, `${script} must be executable`);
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

  for (const pkg of [
    'btrfs-progs', 'cryptsetup', 'libkrun', 'libkrunfw', 'qemu-kvm-core', 'podman',
    'bubblewrap', 'NetworkManager', 'upower', 'power-profiles-daemon', 'pipewire', 'wireplumber',
  ]) {
    assert.ok(wsPkgs.includes(pkg), `workstation.txt missing required package: ${pkg}`);
  }
  for (const pkg of [
    'plymouth', 'plymouth-plugin-two-step',
    'greetd', 'tuigreet', 'niri', 'libseat', 'libinput', 'libdrm',
    'mesa-libgbm', 'mesa-libEGL', 'pixman', 'gtk4', 'wl-clipboard',
  ]) {
    assert.ok(desktopPkgs.includes(pkg), `desktop.txt missing required package: ${pkg}`);
  }

  const wsSet = new Set(wsPkgs);
  assert.deepEqual(desktopPkgs.filter((pkg) => wsSet.has(pkg)), [], 'desktop.txt must not duplicate workstation.txt');

  // Containerfile stages and single-source assembly invariants
  const containerfile = fs.readFileSync(containerfilePath, 'utf8');
  assertMatches(containerfile, [
    /^FROM \$\{FEDORA_BOOTC_IMAGE\} AS base$/m,
    /^FROM base AS alan-os-workstation$/m,
    /^FROM alan-os-workstation AS alan-os-desktop$/m,
    /^ARG ALAN_DEFAULT_COMPOSITOR=niri$/m,
    /assemble-alan-os\.sh[\s\S]*--sku workstation[\s\S]*--mode image/,
    /assemble-alan-os\.sh[\s\S]*--sku desktop[\s\S]*--mode image[\s\S]*--compositor/,
    /--local-alan-comp-bin \/run\/alan-os-src\/bin\/alan-comp/,
    /--local-alan-greeter-bin \/run\/alan-os-src\/bin\/alan-greeter/,
    /test ! -e \/var\/lib\/alan\/credentials\/secrets\.key/,
    /bootc container lint/,
  ]);
  assertNoMatches(containerfile, [/\[Unit\]|\[Service\]|\bdnf\s+install\b/]);

  // Systemd unit contracts
  const enrollUnit = readText('rootfs/usr/lib/systemd/system/alan-os-enroll-creds.service');
  assertMatches(enrollUnit, [
    /ConditionPathExists=!\/etc\/alan-os\/credential\.env/,
    /Before=alan-workstation\.service display-manager\.service/,
    /After=local-fs\.target systemd-sysusers\.service systemd-tmpfiles-setup\.service/,
    /^Environment=ALAN_OS_TPM2_POLICY=auto$/m,
    /^EnvironmentFile=-\/etc\/alan-os\/assembly\.env$/m,
    /^ExecStart=\/usr\/libexec\/alan-os\/enroll-disk-and-creds\.sh --tpm2-mode \$\{ALAN_OS_TPM2_POLICY\}$/m,
  ]);
  assertNoMatches(enrollUnit, [/\$\{[^}]*:-/]);

  const wsService = readText('rootfs/usr/lib/systemd/system/alan-workstation.service');
  assertMatches(wsService, [
    /ExecStartPre=\/usr\/libexec\/alan-os\/init-workstation-config\.sh --profile workstation/,
    /ExecStart=\/usr\/bin\/alan host serve --remote --no-stdin-eof --no-auto-mount/,
    /Requires=alan-os-enroll-creds\.service/,
    /ConditionPathExists=\/etc\/alan-os\/credential\.env/,
    /^EnvironmentFile=\/etc\/alan-os\/credential\.env$/m,
    /RuntimeDirectoryMode=0700/,
    /StateDirectoryMode=0700/,
  ]);
  assertNoMatches(wsService, [/ALAN_OS_WORKSTATION_DEFAULTS/]);

  assertMatches(readText('rootfs/usr/lib/systemd/user/alan-sys-compositor.service'), [
    /ExecStart=\/usr\/bin\/alan __fileserver-sys-compositor --privileged-shell/,
    /^ConditionEnvironment=NIRI_SOCKET$/m,
  ]);
  assertMatches(readText('rootfs/usr/lib/systemd/user/alan-sys-host.service'), [
    /ExecStart=\/usr\/bin\/alan __fileserver-sys-host --privileged-shell/,
  ]);

  const alanHostService = readText('rootfs/usr/lib/systemd/user/alan-host.service');
  assertMatches(alanHostService, [
    /ExecStartPre=\/usr\/libexec\/alan-os\/init-workstation-config\.sh --profile desktop/,
    /ExecStart=\/usr\/bin\/alan host serve --no-stdin-eof --no-auto-mount/,
    /^EnvironmentFile=\/etc\/alan-os\/credential\.env$/m,
    /^EnvironmentFile=-%E\/alan-os\/credential\.env$/m,
    /Restart=on-failure/,
  ]);
  assertNoMatches(alanHostService, [/^Wants=.*alan-sys-compositor\.service/m]);

  const guiService = readText('rootfs/usr/lib/systemd/user/alan-gui.service');
  assertMatches(guiService, [
    /After=.*alan-host\.service/,
    /Wants=.*alan-host\.service/,
    /ExecStartPre=\/usr\/libexec\/alan-os\/wait-for-sysfs-ready\.sh/,
    /ExecStart=\/usr\/bin\/alan-gui/,
    /Restart=on-failure/,
    /^EnvironmentFile=\/etc\/alan-os\/credential\.env$/m,
    /^EnvironmentFile=-%E\/alan-os\/credential\.env$/m,
  ]);
  assertNoMatches(guiService, [/^Wants=.*alan-sys-compositor\.service/m, /ALAN_OS_WORKSTATION_DEFAULTS/]);

  // Flicker-free Plymouth splash, greetd handover drop-in, lock unit, wayland-sessions, alan-comp.toml, and niri config
  assertMatches(readText('rootfs/usr/lib/bootc/kargs.d/20-alan-os-boot-splash.toml'), [
    /^kargs\s*=\s*\["quiet",\s*"splash",\s*"vt\.global_cursor_default=0"\]$/m,
  ]);
  assertMatches(readText('rootfs/etc/plymouth/plymouthd.conf'), [
    /^Theme=alan-os$/m,
    /^ShowDelay=0$/m,
    /^DeviceTimeout=8$/m,
  ]);
  assertMatches(readText('rootfs/usr/share/plymouth/themes/alan-os/alan-os.plymouth'), [
    /^ModuleName=two-step$/m,
    /^BackgroundStartColor=0x0c0e11$/m,
    /^BackgroundEndColor=0x0c0e11$/m,
  ]);
  const pngSig = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  for (const asset of ['watermark.png', 'throbber-0001.png', 'entry.png', 'bullet.png', 'lock.png']) {
    const buf = fs.readFileSync(path.join(deployDir, 'rootfs/usr/share/plymouth/themes/alan-os', asset));
    assert.deepEqual(buf.subarray(0, 8), pngSig, `${asset} must be a valid PNG`);
    assert.ok(buf.length < 8192, `${asset} must remain minimal (<8 KiB)`);
  }
  assertMatches(readText('rootfs/usr/lib/systemd/system/greetd.service.d/10-alan-os-plymouth.conf'), [
    /^Conflicts=plymouth-quit\.service$/m,
    /^After=plymouth-quit-wait\.service$/m,
    /^ExecStartPre=-\/usr\/bin\/plymouth deactivate$/m,
  ]);
  assertMatches(readText('rootfs/usr/lib/systemd/user/alan-lock.service'), [
    /^ExecStart=\/usr\/libexec\/alan-os\/lock-session\.sh$/m,
  ]);
  assertMatches(readText('rootfs/etc/greetd/config.toml'), [
    /^command = "\/usr\/libexec\/alan-os\/start-greeter\.sh --default-compositor niri"$/m,
    /^user = "greeter"$/m,
  ]);
  assertNoMatches(readText('rootfs/etc/greetd/config.toml'), [/^\[initial_session\]/m]);
  assertMatches(readText('rootfs/usr/share/wayland-sessions/alan-os-niri.desktop'), [
    /^Name=AlanOS \(niri\)$/m,
    /^Exec=\/usr\/libexec\/alan-os\/start-session\.sh niri$/m,
  ]);
  assertMatches(readText('rootfs/usr/share/wayland-sessions/alan-os-comp.desktop'), [
    /^Name=AlanOS \(alan-comp\)$/m,
    /^Exec=\/usr\/libexec\/alan-os\/start-session\.sh alan-comp$/m,
  ]);
  assert.equal(
    readText('rootfs/etc/alan-os/alan-comp.toml').trim(),
    [
      'schema_version = 1', '',
      '[layout]', 'default_column_width = 0.5', 'gap_px = 8', 'focus_follows_mouse = false', '',
      '[input]', 'repeat_delay_ms = 250', 'repeat_rate = 30', '',
      '[keybindings]', 'spawn_terminal = ["foot"]',
    ].join('\n'),
  );
  assertMatches(readText('rootfs/etc/alan-os/niri/config.kdl'), [
    /WAYLAND_DISPLAY/, /NIRI_SOCKET/, /systemctl --user import-environment/,
    /alan-sys-compositor\.service/, /alan-sys-host\.service/, /alan-host\.service/, /alan-gui\.service/,
    /spawn "\/usr\/libexec\/alan-os\/with-credential-env\.sh" "foot"/,
  ]);

  // Workstation defaults & OS substrate drop-ins
  const defaultsToml = readText('rootfs/etc/alan-os/workstation-defaults.toml');
  assertMatches(defaultsToml, [
    /allow_full_home_by_default = false/,
    /runtime_desktop_allowed_subpaths\s*=\s*\[\s*"Projects",\s*"Documents",\s*"Notes",?\s*\]/,
    /"~\/Projects"/, /"~\/Documents"/, /"~\/Notes"/,
    /forbid_org_freedesktop_secrets_default = true/,
  ]);
  assertNoMatches(defaultsToml, [/"(\$HOME|\$\{HOME\}|~|\/home|~\/)"/]);

  assertMatches(readText('rootfs/usr/lib/bootc/kargs.d/10-alan-os-security.toml'), [
    /^kargs\s*=\s*\["lsm=landlock,lockdown,yama,integrity,selinux,bpf"\]$/m,
  ]);
  assertMatches(readText('rootfs/usr/lib/sysusers.d/alan-os.conf'), [/^u alan - /m, /^m alan kvm$/m]);
  assertMatches(readText('rootfs/etc/alan-os/storage-layout.toml'), [
    /^filesystem = "btrfs"$/m, /compress=zstd:1/, /noatime/,
    /^name = "@"$/m, /^name = "@home"$/m, /^name = "@var-lib-alan"$/m,
    /^luks_version = 2$/m, /^require_recovery_keyslot = true$/m, /^tpm2_pcrs = \[7\]$/m,
  ]);
  assertMatches(readText('bootc-image-builder.toml'), [
    /^\[\[customizations\.filesystem\]\]$/m, /^mountpoint\s*=\s*"\/"$/m,
    /^minsize\s*=\s*"12 GiB"$/m, /^\[customizations\.kernel\]$/m, /lsm=landlock/,
  ]);

  const imageWorkflow = fs.readFileSync(path.join(repoRoot, '.github/workflows/alan-os-image.yml'), 'utf8');
  assertMatches(imageWorkflow, [
    /^permissions:\n  contents: read$/m, /persist-credentials: false/, /timeout-minutes:/,
    /--target alan-os-workstation/, /--target alan-os-desktop/,
    /bootc install to-disk/, /verify-bootc-update-rollback\.sh/, /verify-host\.sh/,
  ]);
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

  const commonFiles = [
    'usr/bin/alan', 'etc/alan-os/workstation-defaults.toml', 'etc/alan-os/storage-layout.toml',
    'usr/lib/bootc/kargs.d/10-alan-os-security.toml', 'usr/lib/tmpfiles.d/alan-os.conf',
    'usr/lib/sysusers.d/alan-os.conf', 'usr/lib/systemd/system/alan-os-enroll-creds.service',
    'usr/libexec/alan-os/enroll-disk-and-creds.sh', 'usr/libexec/alan-os/init-workstation-config.sh',
    'usr/libexec/alan-os/wait-for-sysfs-ready.sh', 'usr/libexec/alan-os/with-credential-env.sh',
    'etc/profile.d/alan-os-credentials.sh', 'usr/libexec/alan-os/verify-host.sh',
    'usr/libexec/alan-os/verify-bootc-update-rollback.sh',
  ];
  const desktopFiles = [
    'usr/bin/alan-gui', 'etc/greetd/config.toml', 'etc/alan-os/niri/config.kdl',
    'etc/alan-os/alan-comp.toml', 'usr/libexec/alan-os/start-greeter.sh',
    'usr/libexec/alan-os/start-session.sh', 'usr/libexec/alan-os/lock-session.sh',
    'usr/lib/systemd/user/alan-lock.service',
    'usr/lib/bootc/kargs.d/20-alan-os-boot-splash.toml', 'etc/plymouth/plymouthd.conf',
    'usr/share/plymouth/themes/alan-os/alan-os.plymouth',
    'usr/share/plymouth/themes/alan-os/watermark.png',
    'usr/lib/systemd/system/greetd.service.d/10-alan-os-plymouth.conf',
    'usr/share/wayland-sessions/alan-os-niri.desktop', 'usr/share/wayland-sessions/alan-os-comp.desktop',
  ];

  for (const sku of ['workstation', 'desktop']) {
    for (const tpm2 of ['auto', 'required', 'disabled']) {
      const stageRoot = path.join(tmp, `img-${sku}-${tpm2}`);
      assembleRoot({
        sku,
        mode: 'image',
        tpm2,
        root: stageRoot,
        alanBin: fakeAlan,
        guiBin: sku === 'desktop' ? fakeGui : undefined,
      });

      assert.deepEqual(findFilesNamed(stageRoot, 'secrets.key'), [], `--mode image (${sku}/${tpm2}) must NEVER bake secrets.key`);
      for (const rel of commonFiles) assert.equal(fs.existsSync(path.join(stageRoot, rel)), true, `missing ${rel}`);
      assert.equal(
        fs.lstatSync(path.join(stageRoot, 'etc/systemd/system/multi-user.target.wants/alan-os-enroll-creds.service')).isSymbolicLink(),
        true,
      );

      if (sku === 'workstation') {
        assert.equal(fs.lstatSync(path.join(stageRoot, 'etc/systemd/system/multi-user.target.wants/alan-workstation.service')).isSymbolicLink(), true);
        assert.equal(fs.existsSync(path.join(stageRoot, 'etc/greetd/config.toml')), false);
        assert.equal(fs.existsSync(path.join(stageRoot, 'usr/lib/bootc/kargs.d/20-alan-os-boot-splash.toml')), false);
        assert.equal(fs.existsSync(path.join(stageRoot, 'usr/bin/alan-gui')), false);
      } else {
        for (const rel of desktopFiles) assert.equal(fs.existsSync(path.join(stageRoot, rel)), true, `missing ${rel}`);
        assert.equal(fs.lstatSync(path.join(stageRoot, 'etc/systemd/system/display-manager.service')).isSymbolicLink(), true);
        assert.equal(fs.existsSync(path.join(stageRoot, 'etc/systemd/system/multi-user.target.wants/alan-workstation.service')), false);
        assert.equal(fs.existsSync(path.join(stageRoot, 'etc/systemd/user/graphical-session.target.wants/alan-sys-compositor.service')), false);
        for (const unit of ['alan-sys-host.service', 'alan-host.service', 'alan-gui.service']) {
          assert.equal(fs.lstatSync(path.join(stageRoot, 'etc/systemd/user/graphical-session.target.wants', unit)).isSymbolicLink(), true);
        }
        const skelWs = path.join(stageRoot, 'etc/skel/.local/share/Alan/Host Store/workstation.toml');
        assert.equal(modeOf(skelWs), 0o600);
        assert.match(fs.readFileSync(skelWs, 'utf8'), /^\[read_root\]\nenabled = true\nallowed_subpaths = \["Projects", "Documents", "Notes"\]$/m);
        for (const dirName of ['Projects', 'Documents', 'Notes']) {
          assert.equal(fs.statSync(path.join(stageRoot, 'etc/skel', dirName)).isDirectory(), true);
        }
      }

      const { checks: imgChecks } = verifyHostJson(['--image-check', '--expect-sku', sku, '--root', stageRoot], { expectOk: true });
      assert.equal(imgChecks.sku_units.status, 'PASS');
      assert.equal(imgChecks.substrate_configs.status, 'PASS');
      assert.equal(imgChecks.no_baked_image_key.status, 'PASS');
      assert.equal(imgChecks.credential_and_tpm2_posture.status, 'SKIP');

      const credEnvPath = path.join(stageRoot, 'etc/alan-os/credential.env');
      assert.equal(fs.existsSync(credEnvPath), false);
      assert.match(fs.readFileSync(path.join(stageRoot, 'etc/alan-os/assembly.env'), 'utf8'), new RegExp(`^ALAN_OS_TPM2_POLICY=${tpm2}$`, 'm'));

      // Simulate first-boot alan-os-enroll-creds.service
      const stagedEnroll = path.join(stageRoot, 'usr/libexec/alan-os/enroll-disk-and-creds.sh');
      if (tpm2 === 'required') {
        assert.notEqual(runBash(stagedEnroll, ['--tpm2-mode', tpm2, '--root', stageRoot]).status, 0);
        assert.equal(fs.existsSync(credEnvPath), false);
        stageTpmNode(stageRoot);
        const withTpm = runBash(stagedEnroll, ['--tpm2-mode', tpm2, '--root', stageRoot]);
        assert.equal(withTpm.status, 0, withTpm.stdout + withTpm.stderr);
        assertMatches(fs.readFileSync(credEnvPath, 'utf8'), [
          /^ALAN_CREDENTIAL_BACKEND=systemd-creds$/m, /^ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2$/m,
        ]);
      } else {
        const firstBoot = runBash(stagedEnroll, ['--tpm2-mode', tpm2, '--root', stageRoot]);
        assert.equal(firstBoot.status, 0, firstBoot.stdout + firstBoot.stderr);
        assertMatches(fs.readFileSync(credEnvPath, 'utf8'), [
          /^ALAN_CREDENTIAL_BACKEND=envelope$/m, /^ALAN_OS_TPM2_POSTURE=absent_session_envelope$/m,
        ]);
        assert.equal(modeOf(path.join(stageRoot, 'var/lib/alan/credentials/secrets.key')), 0o600);
        const { checks: postChecks } = verifyHostJson(
          ['--expect-sku', sku, '--allow-no-tpm2', '--root', stageRoot],
          { expectOk: true },
        );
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
    const reqFail = assembleRoot({ sku, mode: 'host', tpm2: 'required', root: reqMissingRoot, expectOk: false });
    assert.notEqual(reqFail.status, 0);
    assert.match(reqFail.stderr, /TPM2 is required/i);
    assert.equal(fs.existsSync(path.join(reqMissingRoot, 'etc/alan-os/credential.env')), false);

    // 2. tpm2=required WITH staged /dev/tpmrm0 -> HardwareSealed systemd-creds, no secrets.key
    const reqPresentRoot = path.join(tmp, `host-${sku}-req-present`);
    stageTpmNode(reqPresentRoot);
    assembleRoot({
      sku, mode: 'host', tpm2: 'required', root: reqPresentRoot,
      alanBin: fakeAlan, guiBin: sku === 'desktop' ? fakeGui : undefined,
    });
    assertMatches(fs.readFileSync(path.join(reqPresentRoot, 'etc/alan-os/credential.env'), 'utf8'), [
      /^ALAN_CREDENTIAL_BACKEND=systemd-creds$/m,
      /^ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2$/m,
      /^ALAN_OS_TPM2_POSTURE=tpm2_hardware_sealed$/m,
    ]);
    assert.deepEqual(findFilesNamed(reqPresentRoot, 'secrets.key'), []);

    // 3. tpm2=auto WITH staged /dev/tpmrm0 -> HardwareSealed
    const autoPresentRoot = path.join(tmp, `host-${sku}-auto-present`);
    stageTpmNode(autoPresentRoot);
    assembleRoot({ sku, mode: 'host', tpm2: 'auto', root: autoPresentRoot });
    assertMatches(fs.readFileSync(path.join(autoPresentRoot, 'etc/alan-os/credential.env'), 'utf8'), [
      /^ALAN_CREDENTIAL_BACKEND=systemd-creds$/m, /^ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2$/m,
    ]);

    // 4. tpm2=auto WITHOUT /dev/tpmrm0 and tpm2=disabled -> SessionEnvelope + 0600 >=32B key + idempotency
    for (const mode of ['auto', 'disabled']) {
      const noTpmRoot = path.join(tmp, `host-${sku}-${mode}-notpm`);
      assembleRoot({
        sku, mode: 'host', tpm2: mode, root: noTpmRoot,
        alanBin: fakeAlan, guiBin: sku === 'desktop' ? fakeGui : undefined,
      });
      const credEnv = fs.readFileSync(path.join(noTpmRoot, 'etc/alan-os/credential.env'), 'utf8');
      assertMatches(credEnv, [
        /^ALAN_CREDENTIAL_BACKEND=envelope$/m,
        /^ALAN_CREDENTIAL_KEY_FILE=\/var\/lib\/alan\/credentials\/secrets\.key$/m,
        /^ALAN_OS_TPM2_POSTURE=absent_session_envelope$/m,
      ]);
      assertNoMatches(credEnv, [/^ALAN_SYSTEMD_CREDS_KEY_MODE=/m, /hardware_sealed/i]);

      const keyPath = path.join(noTpmRoot, 'var/lib/alan/credentials/secrets.key');
      const keyStat = fs.lstatSync(keyPath);
      assert.equal(keyStat.isFile(), true);
      assert.equal(keyStat.isSymbolicLink(), false);
      assert.equal(keyStat.mode & 0o777, 0o600);
      assert.ok(keyStat.size >= 32);

      const firstKeyBytes = fs.readFileSync(keyPath);
      assembleRoot({ sku, mode: 'host', tpm2: mode, root: noTpmRoot });
      assert.deepEqual(fs.readFileSync(keyPath), firstKeyBytes, 're-running host assembly must preserve existing secrets.key');
    }
  }

  // 5. Apple Silicon Fedora Asahi preservation in --mode host
  const asahiRoot = path.join(tmp, 'host-asahi');
  fs.mkdirSync(path.join(asahiRoot, 'boot/efi/m1n1'), { recursive: true });
  fs.mkdirSync(path.join(asahiRoot, 'boot/dtb/apple'), { recursive: true });
  const m1n1File = path.join(asahiRoot, 'boot/efi/m1n1/boot.bin');
  fs.writeFileSync(m1n1File, 'asahi-m1n1-sentinel');

  const asahiDry = assembleRoot({ sku: 'desktop', mode: 'host', tpm2: 'disabled', root: asahiRoot, skipPackages: false, dryRun: true });
  assertMatches(asahiDry.stdout, [/asahi_preserved=true/, /--exclude=.*asahi-\\?\*.*m1n1\\?\*.*u-boot\\?\*/]);

  assembleRoot({ sku: 'desktop', mode: 'host', tpm2: 'disabled', root: asahiRoot });
  assert.equal(fs.readFileSync(m1n1File, 'utf8'), 'asahi-m1n1-sentinel');
  assert.match(fs.readFileSync(path.join(asahiRoot, 'etc/alan-os/assembly.env'), 'utf8'), /^ALAN_OS_ASAHI_PRESERVED=true$/m);

  // 6. Symlinked --local-alan-bin fails closed
  const symBin = path.join(tmp, 'alan-symlink');
  fs.symlinkSync(fakeAlan, symBin);
  const symBinRes = assembleRoot({ sku: 'workstation', mode: 'image', root: path.join(tmp, 'img-sym-bin'), alanBin: symBin, expectOk: false });
  assert.notEqual(symBinRes.status, 0);
  assert.match(symBinRes.stderr, /must not be a symlink/);
});

test('enroll-disk-and-creds.sh --dry-run and fail-closed symlink/image-build guards work as specified', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-enroll-');

  // 1. Dry-run with TPM2 present
  const tpmRoot = path.join(tmp, 'tpm-present');
  stageTpmNode(tpmRoot);
  const dryTpm = runBash(enrollScript, ['--tpm2-mode', 'auto', '--luks-device', '/dev/nvme0n1p3', '--root', tpmRoot, '--dry-run']);
  assert.equal(dryTpm.status, 0, dryTpm.stdout + dryTpm.stderr);
  assertMatches(dryTpm.stdout, [
    /systemd-cryptenroll --recovery-key \/dev\/nvme0n1p3/,
    /systemd-cryptenroll --tpm2-device=auto --tpm2-pcrs=7 \/dev\/nvme0n1p3/,
    /ALAN_CREDENTIAL_BACKEND=systemd-creds/, /ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2/, /alan doctor --json/,
  ]);
  assert.equal(fs.existsSync(path.join(tpmRoot, 'etc/alan-os/credential.env')), false);

  // 2. Dry-run with No-TPM2 disabled
  const noTpmRoot = path.join(tmp, 'no-tpm');
  fs.mkdirSync(noTpmRoot, { recursive: true });
  const dryNoTpm = runBash(enrollScript, ['--tpm2-mode', 'disabled', '--luks-device', '/dev/nvme0n1p5', '--root', noTpmRoot, '--dry-run']);
  assert.equal(dryNoTpm.status, 0, dryNoTpm.stdout + dryNoTpm.stderr);
  assertMatches(dryNoTpm.stdout, [
    /systemd-cryptenroll --recovery-key \/dev\/nvme0n1p5/,
    /ALAN_CREDENTIAL_BACKEND=envelope/, /ALAN_OS_TPM2_POSTURE=absent_session_envelope/, /alan doctor --json/,
  ]);
  assert.doesNotMatch(dryNoTpm.stdout, /--tpm2-device=auto/);
  assert.equal(fs.existsSync(path.join(noTpmRoot, 'var/lib/alan/credentials/secrets.key')), false);

  // 3. Required & missing TPM2 fails closed even under --dry-run
  const dryReqFail = runBash(enrollScript, ['--tpm2-mode', 'required', '--root', noTpmRoot, '--dry-run']);
  assert.notEqual(dryReqFail.status, 0);
  assert.match(dryReqFail.stderr, /TPM2 mode is 'required'/);

  // 4. Refuses key creation if ALAN_OS_IMAGE_BUILD=1
  const imgGuard = runBash(enrollScript, ['--tpm2-mode', 'disabled', '--root', noTpmRoot], { ALAN_OS_IMAGE_BUILD: '1' });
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
  const userConfigDir = path.join(tmp, 'user-home/.config/alan-os');
  const userCredEnv = path.join(userConfigDir, 'credential.env');
  const userKeyFile = path.join(userConfigDir, 'secrets.key');
  const colocatedRes = runBash(enrollScript, ['--tpm2-mode', 'disabled', '--credential-env', userCredEnv, '--key-file', userKeyFile]);
  assert.equal(colocatedRes.status, 0, colocatedRes.stdout + colocatedRes.stderr);
  assert.equal(modeOf(userConfigDir), 0o700);
  assert.equal(modeOf(userKeyFile), 0o600);
  assert.equal(modeOf(userCredEnv), 0o600);

  // 7. Existing executable key file (0700) fails closed on re-run
  fs.chmodSync(userKeyFile, 0o700);
  const execKeyRes = runBash(enrollScript, ['--tpm2-mode', 'disabled', '--credential-env', userCredEnv, '--key-file', userKeyFile]);
  assert.notEqual(execKeyRes.status, 0);
  assert.match(execKeyRes.stderr, /invalid permissions/);
});

test('verify-host.sh --json --check-16k-pages enforces TPM2, No-TPM2, socket perms, image key guard, and truthful 16K KVM probe', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-verify-');
  const binSrc = path.join(tmp, 'bins');
  fs.mkdirSync(binSrc, { recursive: true });

  const mockEnvelopeAlan = makeMockAlanDoctor(binSrc, 'alan-envelope', { backendId: 'secrets_enc', trustLevel: 'session_envelope' });
  const mockTpmAlan = makeMockAlanDoctor(binSrc, 'alan-tpm', { backendId: 'systemd_creds', trustLevel: 'hardware_sealed' });
  const mockFakeHwAlan = makeMockAlanDoctor(binSrc, 'alan-fake-hw', { backendId: 'secrets_enc', trustLevel: 'hardware_sealed' });
  const fakeGui = makeFakeBin(binSrc, 'alan-gui', '#!/usr/bin/env bash\necho alan-gui\n');

  // 1. Desktop No-TPM2 staged host (simulating 16K-page M1 Pro Fedora Asahi)
  const desktopNoTpm = path.join(tmp, 'verify-desktop-notpm');
  assembleRoot({ sku: 'desktop', mode: 'host', tpm2: 'disabled', root: desktopNoTpm, alanBin: mockEnvelopeAlan, guiBin: fakeGui });
  const asmEnvPath = path.join(desktopNoTpm, 'etc/alan-os/assembly.env');
  fs.writeFileSync(asmEnvPath, fs.readFileSync(asmEnvPath, 'utf8').replace(/^ALAN_OS_PAGESIZE=.*$/m, 'ALAN_OS_PAGESIZE=16384'));

  const sysfsDir = path.join(tmp, 'sysfs-private');
  fs.mkdirSync(sysfsDir, { mode: 0o700 });
  fs.chmodSync(sysfsDir, 0o700);
  fs.writeFileSync(path.join(sysfsDir, 'sys-security.sock'), '', { mode: 0o600 });

  // 1a. Without --allow-no-tpm2 -> FAIL CLOSED
  const noFlag = verifyHostJson(['--expect-sku', 'desktop', '--root', desktopNoTpm, '--sysfs-dir', sysfsDir], { expectOk: false });
  assert.equal(noFlag.json.overall, 'FAIL');
  assert.equal(noFlag.checks.credential_and_tpm2_posture?.status, 'FAIL');

  // 1b. With --allow-no-tpm2 --check-16k-pages -> PASS, libkrun_kvm_16k = UNSUPPORTED_16K_KVM
  const pass16k = verifyHostJson(
    ['--expect-sku', 'desktop', '--allow-no-tpm2', '--check-16k-pages', '--root', desktopNoTpm, '--sysfs-dir', sysfsDir],
    { expectOk: true },
  );
  assert.equal(pass16k.json.pagesize, 16384);
  assert.equal(pass16k.checks.sku_units.status, 'PASS');
  assert.equal(pass16k.checks.no_baked_image_key.status, 'PASS');
  assert.equal(pass16k.checks.credential_and_tpm2_posture.status, 'PASS');
  assert.match(pass16k.checks.credential_and_tpm2_posture.detail, /doctor=verified\(secrets_enc\/session_envelope\)/);
  assert.equal(pass16k.checks.sysfs_socket_perms.status, 'PASS');
  assert.equal(pass16k.checks.pagesize_16k.status, 'PASS');
  assert.equal(pass16k.checks.alan_gui_restart_survival.status, 'PASS');
  assert.equal(pass16k.checks.libkrun_kvm_16k.status, 'UNSUPPORTED_16K_KVM');

  // 1c. Doctor falsely reporting hardware_sealed on No-TPM2 -> FAIL CLOSED
  const fakeHw = verifyHostJson(['--expect-sku', 'desktop', '--allow-no-tpm2', '--root', desktopNoTpm, '--alan-bin', mockFakeHwAlan], { expectOk: false });
  assert.equal(fakeHw.checks.credential_and_tpm2_posture?.status, 'FAIL');

  // 1d. Broad sysfs socket dir perms (0755) -> FAIL CLOSED
  fs.chmodSync(sysfsDir, 0o755);
  const badPerm = verifyHostJson(['--expect-sku', 'desktop', '--allow-no-tpm2', '--root', desktopNoTpm, '--sysfs-dir', sysfsDir], { expectOk: false });
  assert.equal(badPerm.checks.sysfs_socket_perms?.status, 'FAIL');

  // 1e. Ambient ALAN_CREDENTIAL_KEY_FILE / ALAN_SYSTEMD_CREDS_KEY_MODE must not leak into alan doctor
  fs.chmodSync(sysfsDir, 0o700);
  const leakDetectorAlan = makeFakeBin(
    binSrc,
    'alan-leak-detector',
    `#!/usr/bin/env bash
set -euo pipefail
[[ "\${ALAN_SYSTEMD_CREDS_KEY_MODE:-}" != "leaked_ambient" ]] || { echo "leaked ambient key mode" >&2; exit 1; }
[[ "\${ALAN_CREDENTIAL_KEY_FILE:-}" != "/tmp/leaked-ambient.key" ]] || { echo "leaked ambient key file" >&2; exit 1; }
printf '{"healthy":true,"environment":{"credential_backend":{"backend_id":"secrets_enc","trust_level":"session_envelope","disclosure":"ok","encrypted_at_rest":true,"shared_with_same_uid_session":false}}}\\n'
`,
  );
  verifyHostJson(
    ['--expect-sku', 'desktop', '--allow-no-tpm2', '--root', desktopNoTpm, '--alan-bin', leakDetectorAlan],
    { extraEnv: { ALAN_CREDENTIAL_KEY_FILE: '/tmp/leaked-ambient.key', ALAN_SYSTEMD_CREDS_KEY_MODE: 'leaked_ambient' }, expectOk: true },
  );

  // 1f. Executable 0700 key file fails closed
  const keyFilePath = path.join(desktopNoTpm, 'var/lib/alan/credentials/secrets.key');
  fs.chmodSync(keyFilePath, 0o700);
  verifyHostJson(['--expect-sku', 'desktop', '--allow-no-tpm2', '--root', desktopNoTpm], { expectOk: false });
  fs.chmodSync(keyFilePath, 0o600);

  // 1g. Relative '..' path in credential.env ALAN_CREDENTIAL_KEY_FILE fails closed
  const credEnvPath = path.join(desktopNoTpm, 'etc/alan-os/credential.env');
  const origCredEnv = fs.readFileSync(credEnvPath, 'utf8');
  fs.writeFileSync(
    credEnvPath,
    origCredEnv.replace(/^ALAN_CREDENTIAL_KEY_FILE=.*$/m, 'ALAN_CREDENTIAL_KEY_FILE=/var/lib/alan/credentials/../credentials/secrets.key'),
  );
  const relPath = verifyHostJson(['--expect-sku', 'desktop', '--allow-no-tpm2', '--root', desktopNoTpm], { expectOk: false });
  assert.equal(relPath.checks.credential_and_tpm2_posture?.status, 'FAIL');
  fs.writeFileSync(credEnvPath, origCredEnv);

  // 1h. verify-host.sh must never use `krunvm list` shortcut and must handle composefs overlay-on-btrfs fail-closed
  const verifyScriptText = fs.readFileSync(verifyScript, 'utf8');
  assert.doesNotMatch(verifyScriptText, /krunvm\s+list/);
  assertMatches(verifyScriptText, [/root_fstype" == "overlay"/, /var_fstype="\$\(detect_fstype \/var\)"/, /overlay root without btrfs backing storage/]);

  // 2. TPM2 workstation staged host (4K pages) passes WITHOUT --allow-no-tpm2 and reports libkrun_kvm_16k=SKIP
  const wsTpm = path.join(tmp, 'verify-ws-tpm');
  stageTpmNode(wsTpm);
  assembleRoot({ sku: 'workstation', mode: 'host', tpm2: 'required', root: wsTpm, alanBin: mockTpmAlan });
  const wsAsmEnv = path.join(wsTpm, 'etc/alan-os/assembly.env');
  fs.writeFileSync(wsAsmEnv, fs.readFileSync(wsAsmEnv, 'utf8').replace(/^ALAN_OS_PAGESIZE=.*$/m, 'ALAN_OS_PAGESIZE=4096'));
  const wsV = verifyHostJson(['--expect-sku', 'workstation', '--check-16k-pages', '--root', wsTpm], { expectOk: true });
  assert.equal(wsV.checks.sku_units.status, 'PASS');
  assert.equal(wsV.checks.credential_and_tpm2_posture.status, 'PASS');
  assert.match(wsV.checks.credential_and_tpm2_posture.detail, /doctor=verified\(systemd_creds\/hardware_sealed\)/);
  assert.equal(wsV.checks.pagesize_16k.status, 'SKIP');
  assert.equal(wsV.checks.libkrun_kvm_16k.status, 'SKIP');

  // 3. Staged image root with illegally baked secrets.key -> FAIL CLOSED
  const badImageRoot = path.join(tmp, 'verify-bad-image');
  assembleRoot({ sku: 'workstation', mode: 'image', tpm2: 'auto', root: badImageRoot });
  fs.mkdirSync(path.join(badImageRoot, 'var/lib/alan/credentials'), { recursive: true, mode: 0o700 });
  fs.writeFileSync(path.join(badImageRoot, 'var/lib/alan/credentials/secrets.key'), '0'.repeat(48), { mode: 0o600 });
  const badImg = verifyHostJson(['--expect-sku', 'workstation', '--root', badImageRoot], { expectOk: false });
  assert.equal(badImg.checks.no_baked_image_key?.status, 'FAIL');

  // 4. TPM2-equipped host configured with --tpm2 disabled honors SessionEnvelope with --allow-no-tpm2
  const tpmDisabledRoot = path.join(tmp, 'verify-tpm-present-disabled');
  stageTpmNode(tpmDisabledRoot);
  assembleRoot({ sku: 'desktop', mode: 'host', tpm2: 'disabled', root: tpmDisabledRoot, alanBin: mockEnvelopeAlan, guiBin: fakeGui });
  verifyHostJson(['--expect-sku', 'desktop', '--root', tpmDisabledRoot], { expectOk: false });
  const disOk = verifyHostJson(['--expect-sku', 'desktop', '--allow-no-tpm2', '--root', tpmDisabledRoot], { expectOk: true });
  assert.equal(disOk.checks.credential_and_tpm2_posture?.status, 'PASS');
  assertMatches(disOk.checks.credential_and_tpm2_posture.detail, [/policy=disabled/, /doctor=verified\(secrets_enc\/session_envelope\)/]);

  // 5. No-TPM2 desktop per-user override credential.env + symlink fail-closed
  const userHome = path.join(tmp, 'desktop-user-home');
  const userCredEnv = path.join(userHome, '.config/alan-os/credential.env');
  const userKeyFile = path.join(userHome, '.config/alan-os/secrets.key');
  assert.equal(runBash(enrollScript, ['--tpm2-mode', 'disabled', '--credential-env', userCredEnv, '--key-file', userKeyFile]).status, 0);

  fs.rmSync(path.join(desktopNoTpm, 'var/lib/alan/credentials/secrets.key'));
  const userKeyCheckerAlan = makeFakeBin(
    binSrc,
    'alan-user-key-check',
    `#!/usr/bin/env bash
set -euo pipefail
[[ "\${ALAN_CREDENTIAL_KEY_FILE:-}" == ${JSON.stringify(userKeyFile)} ]] || { echo "wrong key file" >&2; exit 1; }
printf '{"healthy":true,"environment":{"credential_backend":{"backend_id":"secrets_enc","trust_level":"session_envelope","disclosure":"ok","encrypted_at_rest":true,"shared_with_same_uid_session":false}}}\\n'
`,
  );
  const userOk = verifyHostJson(
    ['--expect-sku', 'desktop', '--allow-no-tpm2', '--root', desktopNoTpm, '--user-credential-env', userCredEnv, '--alan-bin', userKeyCheckerAlan],
    { expectOk: true },
  );
  assertMatches(userOk.checks.credential_and_tpm2_posture.detail, [/source=user/, /doctor=verified\(secrets_enc\/session_envelope\)/]);

  const symUserOverride = path.join(tmp, 'symlink-user-cred.env');
  fs.symlinkSync(userCredEnv, symUserOverride);
  const symUser = verifyHostJson(
    ['--expect-sku', 'desktop', '--allow-no-tpm2', '--root', desktopNoTpm, '--user-credential-env', symUserOverride],
    { expectOk: false },
  );
  assert.equal(symUser.checks.credential_and_tpm2_posture?.status, 'FAIL');
});

test('init-workstation-config.sh writes strict 0600 Host Store/workstation.toml without overwriting or following symlinks', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-init-ws-');

  // 1. Desktop profile creates ~/Projects, ~/Documents, ~/Notes and structurally allowlists all three
  const desktopHome = path.join(tmp, 'desktop-home');
  fs.mkdirSync(desktopHome, { recursive: true });
  assert.equal(runBash(initWorkstationScript, ['--profile', 'desktop', '--home', desktopHome]).status, 0);
  for (const sub of ['Projects', 'Documents', 'Notes']) assert.equal(fs.statSync(path.join(desktopHome, sub)).isDirectory(), true);
  const deskTomlPath = path.join(desktopHome, '.local/share/Alan/Host Store/workstation.toml');
  assert.equal(modeOf(deskTomlPath), 0o600);
  assert.deepEqual(nonCommentLines(deskTomlPath), [
    '[read_root]', 'enabled = true', 'allowed_subpaths = ["Projects", "Documents", "Notes"]',
  ]);

  // Idempotency: existing workstation.toml is never overwritten
  const customToml = '[read_root]\nenabled = true\npath = "~/Documents"\n';
  fs.writeFileSync(deskTomlPath, customToml, { mode: 0o600 });
  assert.equal(runBash(initWorkstationScript, ['--profile', 'desktop', '--home', desktopHome]).status, 0);
  assert.equal(fs.readFileSync(deskTomlPath, 'utf8'), customToml);

  // 2. Workstation profile narrows read_root to <home>/workspace
  const wsHome = path.join(tmp, 'ws-home');
  const wsData = path.join(wsHome, 'data');
  fs.mkdirSync(wsHome, { recursive: true });
  assert.equal(runBash(initWorkstationScript, ['--profile', 'workstation', '--home', wsHome, '--xdg-data-home', wsData]).status, 0);
  assert.equal(modeOf(path.join(wsHome, 'workspace')), 0o700);
  const wsTomlPath = path.join(wsData, 'Alan/Host Store/workstation.toml');
  assert.equal(modeOf(wsTomlPath), 0o600);
  assert.deepEqual(nonCommentLines(wsTomlPath), ['[read_root]', 'enabled = true', `path = "${path.join(wsHome, 'workspace')}"`]);

  // 3. Symlinked workstation.toml fails closed
  const symHome = path.join(tmp, 'sym-home');
  const symStore = path.join(symHome, '.local/share/Alan/Host Store');
  fs.mkdirSync(symStore, { recursive: true });
  const outsideTarget = path.join(tmp, 'outside.toml');
  fs.writeFileSync(outsideTarget, 'untouched\n');
  fs.symlinkSync(outsideTarget, path.join(symStore, 'workstation.toml'));
  const symFail = runBash(initWorkstationScript, ['--profile', 'desktop', '--home', symHome]);
  assert.notEqual(symFail.status, 0);
  assert.match(symFail.stderr, /symlinked workstation\.toml/);
  assert.equal(fs.readFileSync(outsideTarget, 'utf8'), 'untouched\n');
});

test('wait-for-sysfs-ready.sh succeeds once compositor sockets bind and fails closed on timeout', async (t) => {
  const sockDir = fs.mkdtempSync(path.join('/tmp', 'alan-sysfs-wait-'));
  t.after(() => fs.rmSync(sockDir, { recursive: true, force: true }));
  const listenUnix = (sockPath) =>
    new Promise((resolve, reject) => {
      const server = net.createServer();
      server.once('error', reject);
      server.listen(sockPath, () => resolve(server));
    });

  // 1. Timeout when sockets are missing
  const missRes = runBash(waitSysfsScript, ['--dir', sockDir, '--timeout-ms', '150', '--interval-ms', '50']);
  assert.notEqual(missRes.status, 0);
  assert.match(missRes.stderr, /timed out/);

  // 2. Partial readiness still times out
  const secServer = await listenUnix(path.join(sockDir, 'sys-security.sock'));
  t.after(() => secServer.close());
  assert.notEqual(runBash(waitSysfsScript, ['--dir', sockDir, '--timeout-ms', '150', '--interval-ms', '50']).status, 0);

  // 3. Delayed bind of sys-win.sock wakes waiter and exits 0
  const child = spawn('bash', [waitSysfsScript, '--dir', sockDir, '--timeout-ms', '2000', '--interval-ms', '50'], {
    cwd: repoRoot, encoding: 'utf8',
  });
  let winServer = null;
  const timer = setTimeout(async () => {
    winServer = await listenUnix(path.join(sockDir, 'sys-win.sock'));
  }, 150);
  t.after(() => {
    clearTimeout(timer);
    if (winServer) winServer.close();
  });
  assert.equal(await new Promise((resolve) => child.on('close', (rc) => resolve(rc))), 0);
});

test('with-credential-env.sh and /etc/profile.d/alan-os-credentials.sh propagate policy safely without shell execution', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-cred-env-');
  const sysEnv = path.join(tmp, 'sys-credential.env');
  const userConfigHome = path.join(tmp, 'user-config');
  const userEnv = path.join(userConfigHome, 'alan-os/credential.env');
  const pwnMarker = path.join(tmp, 'pwned');
  fs.mkdirSync(path.dirname(userEnv), { recursive: true });

  fs.writeFileSync(
    sysEnv,
    [
      '# system credential env', 'ALAN_CREDENTIAL_BACKEND=systemd-creds',
      'ALAN_SYSTEMD_CREDS_KEY_MODE=tpm2', 'ALAN_OS_TPM2_POSTURE=tpm2_hardware_sealed',
      `UNRELATED_VAR=$(touch ${pwnMarker})`, `touch ${pwnMarker}`,
    ].join('\n') + '\n',
  );

  // 1. Loads system policy and preserves command flags without executing shell commands
  const sysOnly = runBash(withCredEnvScript, [
    '--system-env', sysEnv, '--user-env', path.join(tmp, 'nonexistent-user.env'),
    'bash', '-c',
    'printf "B=%s|K=%s|M=%s|P=%s|U=%s|ARG=%s\\n" "${ALAN_CREDENTIAL_BACKEND:-}" "${ALAN_CREDENTIAL_KEY_FILE:-}" "${ALAN_SYSTEMD_CREDS_KEY_MODE:-}" "${ALAN_OS_TPM2_POSTURE:-}" "${UNRELATED_VAR:-}" "$1"',
    '--', '--config-flag-preserved',
  ]);
  assert.equal(sysOnly.status, 0, sysOnly.stdout + sysOnly.stderr);
  assert.equal(sysOnly.stdout.trim(), 'B=systemd-creds|K=|M=tpm2|P=tpm2_hardware_sealed|U=|ARG=--config-flag-preserved');
  assert.equal(fs.existsSync(pwnMarker), false);

  // 2. Per-user override clears stale system key mode and applies envelope policy
  fs.writeFileSync(
    userEnv,
    [
      'ALAN_CREDENTIAL_BACKEND="envelope"', `ALAN_CREDENTIAL_KEY_FILE='${tmp}/secrets.key'`,
      'ALAN_OS_TPM2_POSTURE=absent_session_envelope', `LD_PRELOAD=$(touch ${pwnMarker})`,
    ].join('\n') + '\n',
  );
  const overrideRes = runBash(withCredEnvScript, [
    '--system-env', sysEnv, '--user-env', userEnv, 'bash', '-c',
    'printf "B=%s|K=%s|M=%s|P=%s|L=%s\\n" "${ALAN_CREDENTIAL_BACKEND:-}" "${ALAN_CREDENTIAL_KEY_FILE:-}" "${ALAN_SYSTEMD_CREDS_KEY_MODE:-}" "${ALAN_OS_TPM2_POSTURE:-}" "${LD_PRELOAD:-}"',
  ]);
  assert.equal(overrideRes.status, 0, overrideRes.stdout + overrideRes.stderr);
  assert.equal(overrideRes.stdout.trim(), `B=envelope|K=${tmp}/secrets.key|M=|P=absent_session_envelope|L=`);
  assert.equal(fs.existsSync(pwnMarker), false);

  // 3. Symlinked credential env fails closed
  const symEnv = path.join(tmp, 'symlink.env');
  fs.symlinkSync(sysEnv, symEnv);
  const symRes = runBash(withCredEnvScript, ['--system-env', symEnv, 'true']);
  assert.notEqual(symRes.status, 0);
  assert.match(symRes.stderr, /symlinked credential env/);

  // 4. POSIX /etc/profile.d/alan-os-credentials.sh works under sh & bash, clears stale keys, skips symlinks
  for (const shellBin of ['sh', 'bash']) {
    const profRes = spawnSync(
      shellBin,
      ['-c', '. "$1"; printf "B=%s|K=%s|M=%s|P=%s|L=%s\\n" "${ALAN_CREDENTIAL_BACKEND:-}" "${ALAN_CREDENTIAL_KEY_FILE:-}" "${ALAN_SYSTEMD_CREDS_KEY_MODE:-}" "${ALAN_OS_TPM2_POSTURE:-}" "${LD_PRELOAD:-}"', '--', profileCredScript],
      { env: { PATH: process.env.PATH, HOME: tmp, XDG_CONFIG_HOME: userConfigHome, ALAN_CREDENTIAL_BACKEND: 'systemd-creds', ALAN_SYSTEMD_CREDS_KEY_MODE: 'tpm2' }, encoding: 'utf8' },
    );
    assert.equal(profRes.status, 0, profRes.stdout + profRes.stderr);
    assert.equal(profRes.stdout.trim(), `B=envelope|K=${tmp}/secrets.key|M=|P=absent_session_envelope|L=`);
    assert.equal(fs.existsSync(pwnMarker), false);
  }

  // 5. profile.d skips symlinked user credential.env without killing login shell
  const symUserCfg = path.join(tmp, 'sym-user-cfg');
  fs.mkdirSync(path.join(symUserCfg, 'alan-os'), { recursive: true });
  fs.symlinkSync(userEnv, path.join(symUserCfg, 'alan-os/credential.env'));
  const profSymRes = spawnSync('sh', ['-c', '. "$1"; printf "B=%s\\n" "${ALAN_CREDENTIAL_BACKEND:-}"', '--', profileCredScript], {
    env: { PATH: process.env.PATH, HOME: tmp, XDG_CONFIG_HOME: symUserCfg }, encoding: 'utf8',
  });
  assert.equal(profSymRes.status, 0);
  assert.equal(profSymRes.stdout.trim(), 'B=');

  // 6. Partial credential.env omitting ALAN_OS_TPM2_POSTURE succeeds under set -e in both scripts
  const partialCfgHome = path.join(tmp, 'partial-cfg');
  fs.mkdirSync(path.join(partialCfgHome, 'alan-os'), { recursive: true });
  const partialEnv = path.join(partialCfgHome, 'alan-os/credential.env');
  fs.writeFileSync(partialEnv, `ALAN_CREDENTIAL_BACKEND=envelope\nALAN_CREDENTIAL_KEY_FILE=${tmp}/partial.key\n`);
  const partialWrapper = runBash(withCredEnvScript, [
    '--system-env', partialEnv, '--user-env', path.join(tmp, 'missing.env'),
    'bash', '-c', 'printf "B=%s|K=%s|P=%s\\n" "${ALAN_CREDENTIAL_BACKEND:-}" "${ALAN_CREDENTIAL_KEY_FILE:-}" "${ALAN_OS_TPM2_POSTURE:-}"',
  ]);
  assert.equal(partialWrapper.status, 0, partialWrapper.stdout + partialWrapper.stderr);
  assert.equal(partialWrapper.stdout.trim(), `B=envelope|K=${tmp}/partial.key|P=`);

  const partialProfile = spawnSync(
    'sh',
    ['-e', '-c', '. "$1"; printf "B=%s|K=%s|P=%s\\n" "${ALAN_CREDENTIAL_BACKEND:-}" "${ALAN_CREDENTIAL_KEY_FILE:-}" "${ALAN_OS_TPM2_POSTURE:-}"', '--', profileCredScript],
    { env: { PATH: process.env.PATH, HOME: tmp, XDG_CONFIG_HOME: partialCfgHome }, encoding: 'utf8' },
  );
  assert.equal(partialProfile.status, 0, partialProfile.stdout + partialProfile.stderr);
  assert.equal(partialProfile.stdout.trim(), `B=envelope|K=${tmp}/partial.key|P=`);
});

test('verify-host.sh --luks-device and enroll-disk-and-creds.sh --unlock-key-file enforce LUKS2 + recovery + TPM2 PCR 7 fail-closed', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-luks-');
  const binDir = path.join(tmp, 'bins');
  fs.mkdirSync(binDir, { recursive: true });

  const passFile = path.join(tmp, 'luks.pass');
  fs.writeFileSync(passFile, 'dummy-pass', { mode: 0o600 });
  const dryUnlock = runBash(enrollScript, ['--tpm2-mode', 'disabled', '--luks-device', '/dev/loop9', '--unlock-key-file', passFile, '--dry-run']);
  assert.equal(dryUnlock.status, 0, dryUnlock.stdout + dryUnlock.stderr);
  assert.match(dryUnlock.stdout, new RegExp(`systemd-cryptenroll --unlock-key-file=${passFile.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} --recovery-key /dev/loop9`));

  const mockEnvAlan = makeMockAlanDoctor(binDir, 'alan-env', { backendId: 'secrets_enc', trustLevel: 'session_envelope' });
  const mockTpmAlan = makeMockAlanDoctor(binDir, 'alan-tpm', { backendId: 'systemd_creds', trustLevel: 'hardware_sealed' });

  const noTpmRoot = path.join(tmp, 'root-notpm');
  assembleRoot({ sku: 'desktop', mode: 'host', tpm2: 'disabled', root: noTpmRoot, alanBin: mockEnvAlan });

  const tpmReqRoot = path.join(tmp, 'root-tpm-req');
  stageTpmNode(tpmReqRoot);
  assembleRoot({ sku: 'workstation', mode: 'host', tpm2: 'required', root: tpmReqRoot, alanBin: mockTpmAlan });

  const fakeLuksFile = path.join(tmp, 'luks2.img');
  fs.writeFileSync(fakeLuksFile, 'mock-luks-header');
  const makeMockCryptsetup = (name, dumpText) =>
    makeFakeBin(binDir, name, `#!/usr/bin/env bash\nset -euo pipefail\n[[ "\${1:-}" == "luksDump" ]] || exit 1\ncat <<'DUMP'\n${dumpText}\nDUMP\n`);

  const csFullTpm = makeMockCryptsetup('cs-full-tpm', 'LUKS header information\nVersion:        2\nTokens:\n  0: systemd-recovery\n\tKeyslot: 1\n  1: systemd-tpm2\n\ttpm2-hash-pcrs: 7\n\ttpm2-pcr-bank: sha256\n\tKeyslot: 2');
  const csRecoveryOnly = makeMockCryptsetup('cs-recovery-only', 'LUKS header information\nVersion:        2\nTokens:\n  0: systemd-recovery\n\tKeyslot: 1');
  const csNoRecovery = makeMockCryptsetup('cs-no-recovery', 'LUKS header information\nVersion:        2\nTokens:\n  0: systemd-tpm2\n\ttpm2-hash-pcrs: 7\n\tKeyslot: 1');
  const csWrongPcr = makeMockCryptsetup('cs-wrong-pcr', 'LUKS header information\nVersion:        2\nTokens:\n  0: systemd-recovery\n\tKeyslot: 1\n  1: systemd-tpm2\n\ttpm2-hash-pcrs: 0+17\n\tKeyslot: 2');
  const csMultiPcr7 = makeMockCryptsetup('cs-multi-pcr7', 'LUKS header information\nVersion:        2\nTokens:\n  0: systemd-recovery\n\tKeyslot: 1\n  1: systemd-tpm2\n\ttpm2-hash-pcrs: 0+7\n\tKeyslot: 2');
  const csLuks1 = makeMockCryptsetup('cs-luks1', 'LUKS header information\nVersion:        1');

  // 1. TPM2-required + LUKS2 recovery + TPM2 PCR 7 (single & multi-PCR 0+7) -> PASS
  for (const csBin of [csFullTpm, csMultiPcr7]) {
    const { checks } = verifyHostJson(
      ['--expect-sku', 'workstation', '--root', tpmReqRoot, '--luks-device', fakeLuksFile, '--cryptsetup-bin', csBin],
      { expectOk: true },
    );
    assert.equal(checks.luks2_enrollment?.status, 'PASS');
  }

  // 2. No-TPM2 + recovery-only -> PASS with --allow-no-tpm2
  const noTpmLuks = verifyHostJson(
    ['--expect-sku', 'desktop', '--allow-no-tpm2', '--root', noTpmRoot, '--luks-device', fakeLuksFile, '--cryptsetup-bin', csRecoveryOnly],
    { expectOk: true },
  );
  assert.equal(noTpmLuks.checks.luks2_enrollment?.status, 'PASS');
  assert.match(noTpmLuks.checks.luks2_enrollment.detail, /systemd-tpm2=absent/);

  // 3. TPM2-required + recovery-only -> FAIL CLOSED even with --allow-no-tpm2
  const reqMissing = verifyHostJson(
    ['--expect-sku', 'workstation', '--allow-no-tpm2', '--root', tpmReqRoot, '--luks-device', fakeLuksFile, '--cryptsetup-bin', csRecoveryOnly],
    { expectOk: false },
  );
  assert.equal(reqMissing.checks.luks2_enrollment?.status, 'FAIL');

  // 4. Missing recovery, wrong PCR (0+17), and LUKS1 all FAIL CLOSED
  for (const [label, bin, root, extra] of [
    ['missing recovery token', csNoRecovery, noTpmRoot, ['--expect-sku', 'desktop', '--allow-no-tpm2']],
    ['wrong PCR (0+17)', csWrongPcr, tpmReqRoot, ['--expect-sku', 'workstation']],
    ['LUKS1', csLuks1, noTpmRoot, ['--expect-sku', 'desktop', '--allow-no-tpm2']],
  ]) {
    const { checks } = verifyHostJson([...extra, '--root', root, '--luks-device', fakeLuksFile, '--cryptsetup-bin', bin], { expectOk: false });
    assert.equal(checks.luks2_enrollment?.status, 'FAIL', `${label} must mark luks2_enrollment=FAIL`);
  }
});

test('verify-bootc-update-rollback.sh supports --dry-run and verifies atomic switch, upgrade, rollback, and fail-closed mismatches', (t) => {
  const tmp = makeTmpDir(t, 'alan-os-bootc-verify-');
  const binDir = path.join(tmp, 'bins');
  fs.mkdirSync(binDir, { recursive: true });

  // 1. --dry-run works without mutating state or requiring live bootc
  const dryState = path.join(tmp, 'dry-state.env');
  const dryRes = runBash(verifyBootcScript, [
    '--mode', 'host', '--target-image', 'ghcr.io/thinksmart-systems/alan-os-desktop:latest',
    '--state-file', dryState, '--dry-run', '--json',
  ]);
  assert.equal(dryRes.status, 0, dryRes.stdout + dryRes.stderr);
  const dryJson = JSON.parse(dryRes.stdout);
  assert.equal(dryJson.overall, 'PASS');
  assert.equal(dryJson.dry_run, true);
  assert.equal(dryJson.phase, 'stage-switch');
  assert.equal(fs.existsSync(dryState), false);

  // 2. --mode inspect rejects mutating phases fail-closed
  const inspectReject = runBash(verifyBootcScript, ['--mode', 'inspect', '--phase', 'stage-switch', '--target-image', 'ghcr.io/thinksmart-systems/alan-os-desktop:latest']);
  assert.notEqual(inspectReject.status, 0);
  assert.match(inspectReject.stderr, /only permits read-only --phase status/);

  // 3. Full mock bootc A/B lifecycle + sticky parent dir preservation + no-op rollback fail-closed
  const mockStatusFile = path.join(tmp, 'bootc-status.json');
  const stateDir = path.join(tmp, 'sticky-state-dir');
  fs.mkdirSync(stateDir);
  fs.chmodSync(stateDir, 0o1777);
  const stateFile = path.join(stateDir, 'bootc-verify.env');
  const digestV1 = 'sha256:1111111111111111111111111111111111111111111111111111111111111111';
  const digestV2 = 'sha256:2222222222222222222222222222222222222222222222222222222222222222';
  const imgV1 = '10.0.2.2:5000/alan-os-workstation:v1';
  const imgV2 = '10.0.2.2:5000/alan-os-workstation:v2';

  const slot = (s) => (s ? { image: { image: { image: s.image }, imageDigest: s.digest } } : null);
  const writeMockStatus = ({ booted, staged = null, rollback = null, rollbackQueued = false }) =>
    fs.writeFileSync(mockStatusFile, JSON.stringify({ status: { booted: slot(booted), staged: slot(staged), rollback: slot(rollback), rollbackQueued } }));

  const mockBootc = makeFakeBin(
    binDir,
    'bootc',
    `#!/usr/bin/env bash
set -euo pipefail
case "\${1:-}" in
  status) cat ${JSON.stringify(mockStatusFile)} ;;
  switch)
    target="\${2:?missing target}"
    staged_dig=$([[ "\${MOCK_SAME_DIGEST:-0}" == "1" ]] && printf '%s' ${JSON.stringify(digestV1)} || printf '%s' ${JSON.stringify(digestV2)})
    printf '{"status":{"booted":{"image":{"image":{"image":"%s"},"imageDigest":"%s"}},"staged":{"image":{"image":{"image":"%s"},"imageDigest":"%s"}},"rollback":null,"rollbackQueued":false}}\\n' \
      ${JSON.stringify(imgV1)} ${JSON.stringify(digestV1)} "$target" "$staged_dig" >${JSON.stringify(mockStatusFile)}
    ;;
  rollback)
    [[ "\${MOCK_NOOP_ROLLBACK:-0}" != "1" ]] || exit 0
    printf '{"status":{"booted":{"image":{"image":{"image":"%s"},"imageDigest":"%s"}},"staged":null,"rollback":{"image":{"image":{"image":"%s"},"imageDigest":"%s"}},"rollbackQueued":true}}\\n' \
      ${JSON.stringify(imgV2)} ${JSON.stringify(digestV2)} ${JSON.stringify(imgV1)} ${JSON.stringify(digestV1)} >${JSON.stringify(mockStatusFile)}
    ;;
  *) exit 1 ;;
esac
`,
  );
  const mockVerifyHost = makeFakeBin(binDir, 'verify-host.sh', '#!/usr/bin/env bash\nprintf \'{"overall":"PASS","checks":[]}\\n\'\n');
  const runBootcPhase = (phase, extraArgs = [], extraEnv = {}) =>
    runBash(
      verifyBootcScript,
      ['--mode', 'host', '--phase', phase, '--state-file', stateFile, '--bootc-bin', mockBootc, '--verify-host-bin', mockVerifyHost, ...extraArgs, '--json'],
      extraEnv,
    );

  // 3a. Identical staged and booted digest fails closed
  writeMockStatus({ booted: { image: imgV1, digest: digestV1 } });
  const sameDig = runBootcPhase('stage-switch', ['--target-image', imgV2], { MOCK_SAME_DIGEST: '1' });
  assert.notEqual(sameDig.status, 0);
  assert.equal(JSON.parse(sameDig.stdout).overall, 'FAIL');

  // 3b. Valid stage-switch v1 -> v2 preserves sticky dir mode (1777) and writes 0600 state
  writeMockStatus({ booted: { image: imgV1, digest: digestV1 } });
  const stageRes = runBootcPhase('stage-switch', ['--target-image', imgV2]);
  assert.equal(stageRes.status, 0, stageRes.stdout + stageRes.stderr);
  assert.equal(JSON.parse(stageRes.stdout).overall, 'PASS');
  assert.equal(modeOf(stateFile), 0o600);
  assert.equal(modeOf(stateDir), 0o1777);

  // 3c. Post-reboot verify-updated fails closed if still booted on v1
  writeMockStatus({ booted: { image: imgV1, digest: digestV1 } });
  assert.notEqual(runBootcPhase('verify-updated').status, 0);

  // 3d. Post-reboot verify-updated passes when booted == v2 and rollback == v1
  writeMockStatus({ booted: { image: imgV2, digest: digestV2 }, rollback: { image: imgV1, digest: digestV1 } });
  const updatedRes = runBootcPhase('verify-updated');
  assert.equal(updatedRes.status, 0, updatedRes.stdout + updatedRes.stderr);
  assert.equal(JSON.parse(updatedRes.stdout).overall, 'PASS');

  // 3e-0. No-op rollback fails closed
  const rbNoop = runBootcPhase('stage-rollback', ['--skip-verify-host'], { MOCK_NOOP_ROLLBACK: '1' });
  assert.notEqual(rbNoop.status, 0);
  assert.equal(JSON.parse(rbNoop.stdout).checks.find((c) => c.name === 'bootc_rollback_stage')?.status, 'FAIL');

  // 3e. stage-rollback queues rollback toward v1
  const rbStage = runBootcPhase('stage-rollback', ['--skip-verify-host']);
  assert.equal(rbStage.status, 0, rbStage.stdout + rbStage.stderr);
  assert.equal(JSON.parse(rbStage.stdout).overall, 'PASS');
  assert.equal(JSON.parse(rbStage.stdout).rollback.queued, true);

  // 3f. Post-rollback reboot verify-rolled-back passes when booted == v1
  writeMockStatus({ booted: { image: imgV1, digest: digestV1 }, rollback: { image: imgV2, digest: digestV2 } });
  const rbDone = runBootcPhase('verify-rolled-back');
  assert.equal(rbDone.status, 0, rbDone.stdout + rbDone.stderr);
  assert.equal(JSON.parse(rbDone.stdout).overall, 'PASS');
});

test('dual-session compositor assembly (--compositor, --local-alan-comp-bin) and start-session.sh prevent socket races and fail closed', async (t) => {
  const tmp = makeTmpDir(t, 'alan-os-dual-session-');
  const binSrc = path.join(tmp, 'bins');
  fs.mkdirSync(binSrc, { recursive: true });
  const fakeAlan = makeFakeBin(binSrc, 'alan', '#!/usr/bin/env bash\necho alan\n');
  const fakeGui = makeFakeBin(binSrc, 'alan-gui', '#!/usr/bin/env bash\necho alan-gui\n');
  const bootstrapMarker = path.join(tmp, 'bootstrapped.marker');
  const fakeCompScript = path.join(binSrc, 'fake-alan-comp.mjs');
  fs.writeFileSync(
    fakeCompScript,
    `import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
const marker = process.env.TEST_BOOTSTRAP_MARKER || '';
const args = process.argv.slice(2).join(' ');
console.log(\`COMP_ARGS=\${args}|DESK=\${process.env.XDG_CURRENT_DESKTOP || ''}|TYPE=\${process.env.XDG_SESSION_TYPE || ''}|WD=\${process.env.WAYLAND_DISPLAY || ''}|NIRI=\${process.env.NIRI_SOCKET || ''}|SYSFS=\${process.env.ALAN_SYSFS_DIR || ''}|CRED=\${process.env.ALAN_CREDENTIAL_BACKEND || ''}\`);
const servers = [];
const listen = (p) => new Promise((res, rej) => {
  const s = net.createServer();
  s.once('error', rej);
  s.listen(p, () => { servers.push(s); res(); });
});
await listen(path.join(process.env.ALAN_SYSFS_DIR, 'sys-win.sock'));
await listen(path.join(process.env.ALAN_SYSFS_DIR, 'sys-security.sock'));
await listen(path.join(process.env.XDG_RUNTIME_DIR, 'wayland-1'));
const deadline = Date.now() + 5000;
while (marker && !fs.existsSync(marker) && Date.now() < deadline) {
  await new Promise((r) => setTimeout(r, 25));
}
for (const s of servers) s.close();
process.exit(0);
`,
  );
  const fakeComp = makeFakeBin(
    binSrc,
    'alan-comp',
    `#!/usr/bin/env bash\nset -euo pipefail\nexec ${JSON.stringify(process.execPath)} ${JSON.stringify(fakeCompScript)} "$@"\n`,
  );
  const failingComp = makeFakeBin(
    binSrc,
    'alan-comp-fail',
    '#!/usr/bin/env bash\necho "drm backend unavailable" >&2\nexit 42\n',
  );
  const fakeNiri = makeFakeBin(
    binSrc,
    'niri',
    `#!/usr/bin/env bash\nset -euo pipefail\nprintf 'NIRI_ARGS=%s|DESK=%s|TYPE=%s|CRED=%s\\n' "$*" "\${XDG_CURRENT_DESKTOP:-}" "\${XDG_SESSION_TYPE:-}" "\${ALAN_CREDENTIAL_BACKEND:-}"\n`,
  );

  // 1. --compositor alan-comp + --local-alan-comp-bin installs immutable /usr/bin/alan-comp & removes legacy wants symlink
  const compRoot = path.join(tmp, 'desktop-comp');
  const legacyWantsDir = path.join(compRoot, 'etc/systemd/user/graphical-session.target.wants');
  fs.mkdirSync(legacyWantsDir, { recursive: true });
  fs.symlinkSync('/usr/lib/systemd/user/alan-sys-compositor.service', path.join(legacyWantsDir, 'alan-sys-compositor.service'));

  assembleRoot({
    sku: 'desktop', mode: 'image', compositor: 'alan-comp', root: compRoot,
    alanBin: fakeAlan, guiBin: fakeGui, compBin: fakeComp,
  });
  assert.equal(modeOf(path.join(compRoot, 'usr/bin/alan-comp')), 0o755);
  assert.equal(fs.existsSync(path.join(compRoot, 'usr/local/bin/alan-comp')), false);
  assert.equal(fs.existsSync(path.join(legacyWantsDir, 'alan-sys-compositor.service')), false);
  assert.match(fs.readFileSync(path.join(compRoot, 'etc/alan-os/assembly.env'), 'utf8'), /^ALAN_OS_DEFAULT_COMPOSITOR=alan-comp$/m);
  assert.match(fs.readFileSync(path.join(compRoot, 'etc/greetd/config.toml'), 'utf8'), /^command = "\/usr\/libexec\/alan-os\/start-greeter\.sh --default-compositor alan-comp"$/m);
  assert.match(fs.readFileSync(path.join(compRoot, 'usr/lib/systemd/user-preset/80-alan-os.preset'), 'utf8'), /^disable alan-sys-compositor\.service$/m);

  verifyHostJson(['--image-check', '--expect-sku', 'desktop', '--root', compRoot], { expectOk: true });

  // Re-adding global alan-sys-compositor.service symlink must fail closed in verify-host.sh
  fs.symlinkSync('/usr/lib/systemd/user/alan-sys-compositor.service', path.join(legacyWantsDir, 'alan-sys-compositor.service'));
  const legacyFail = verifyHostJson(['--image-check', '--expect-sku', 'desktop', '--root', compRoot], { expectOk: false });
  assert.equal(legacyFail.checks.sku_units?.status, 'FAIL');

  // 1b. Symlinked etc/greetd/config.toml fails closed during assembly
  const symGreetdRoot = path.join(tmp, 'desktop-sym-greetd');
  fs.mkdirSync(path.join(symGreetdRoot, 'etc/greetd'), { recursive: true });
  const outsideGreetd = path.join(tmp, 'outside-greetd.toml');
  fs.writeFileSync(outsideGreetd, 'untouched\n');
  fs.symlinkSync(outsideGreetd, path.join(symGreetdRoot, 'etc/greetd/config.toml'));
  const symGreetd = assembleRoot({ sku: 'desktop', mode: 'image', compositor: 'alan-comp', root: symGreetdRoot, expectOk: false });
  assert.notEqual(symGreetd.status, 0);
  assert.match(symGreetd.stderr, /symlinked greetd config/);
  assert.equal(fs.readFileSync(outsideGreetd, 'utf8'), 'untouched\n');

  // 2. Invalid --compositor fails closed; workstation ignores --local-alan-comp-bin
  const badComp = assembleRoot({ sku: 'desktop', mode: 'image', compositor: 'sway', root: path.join(tmp, 'bad-comp'), expectOk: false });
  assert.notEqual(badComp.status, 0);
  assert.match(badComp.stderr, /invalid --compositor/);

  const wsRoot = path.join(tmp, 'ws-ignores-comp');
  assembleRoot({ sku: 'workstation', mode: 'image', root: wsRoot, compBin: fakeComp });
  assert.equal(fs.existsSync(path.join(wsRoot, 'usr/bin/alan-comp')), false);
  assert.equal(fs.existsSync(path.join(wsRoot, 'usr/local/bin/alan-comp')), false);

  // 3. start-session.sh runtime behavior
  const credEnv = path.join(tmp, 'cred.env');
  fs.writeFileSync(credEnv, 'ALAN_CREDENTIAL_BACKEND=systemd-creds\nALAN_SYSTEMD_CREDS_KEY_MODE=tpm2\n');
  const testWithCred = makeFakeBin(
    binSrc,
    'with-cred-wrapper',
    `#!/usr/bin/env bash\nset -euo pipefail\nexec ${JSON.stringify(withCredEnvScript)} --system-env ${JSON.stringify(credEnv)} --user-env ${JSON.stringify(path.join(tmp, 'no-user.env'))} "$@"\n`,
  );

  // 3a. Missing alan-comp binary fails closed with actionable diagnostic
  const missingComp = runBash(startSessionScript, ['--alan-comp-bin', path.join(tmp, 'missing-alan-comp'), '--with-cred-bin', testWithCred, 'alan-comp']);
  assert.notEqual(missingComp.status, 0);
  assertMatches(missingComp.stderr, [/alan-comp binary is not installed/, /AlanOS \(niri\)/]);

  // 3b. Dry-run works for both niri and alan-comp
  const dryNiri = runBash(startSessionScript, ['--dry-run', 'niri']);
  assert.equal(dryNiri.status, 0, dryNiri.stdout + dryNiri.stderr);
  assert.match(dryNiri.stdout, /session=niri exec:.*with-credential-env\.sh.*\/usr\/bin\/niri --config \/etc\/alan-os\/niri\/config\.kdl/);

  const dryComp = runBash(startSessionScript, ['--dry-run', '--alan-comp-bin', fakeComp, 'alan-comp']);
  assert.equal(dryComp.status, 0, dryComp.stdout + dryComp.stderr);
  assertMatches(dryComp.stdout, [
    /systemctl --user stop alan-sys-compositor\.service/,
    /unset-environment NIRI_SOCKET WAYLAND_DISPLAY/,
    /--privileged-shell --plymouth-handover --config \/etc\/alan-os\/alan-comp\.toml/,
    /import-environment WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE GDK_BACKEND ALAN_SYSFS_DIR/,
    /dbus-update-activation-environment --systemd WAYLAND_DISPLAY/,
    /systemctl --user start --no-block alan-sys-host\.service alan-host\.service alan-gui\.service/,
  ]);

  const dryCompFlag = runBash(startSessionScript, ['--dry-run', '--alan-comp-bin', fakeComp, '--compositor', 'alan-comp']);
  assert.equal(dryCompFlag.status, 0, dryCompFlag.stdout + dryCompFlag.stderr);
  assert.match(dryCompFlag.stdout, /--privileged-shell --plymouth-handover --config \/etc\/alan-os\/alan-comp\.toml/);
  const dupComp = runBash(startSessionScript, ['--dry-run', '--compositor', 'niri', 'alan-comp']);
  assert.notEqual(dupComp.status, 0);

  // 3c. Live niri session wraps with credential env and passes /etc/alan-os/niri/config.kdl
  const niriConfig = path.join(deployDir, 'rootfs/etc/alan-os/niri/config.kdl');
  const liveNiri = runBash(startSessionScript, ['--niri-bin', fakeNiri, '--niri-config', niriConfig, '--with-cred-bin', testWithCred, 'niri']);
  assert.equal(liveNiri.status, 0, liveNiri.stdout + liveNiri.stderr);
  assert.equal(liveNiri.stdout.trim(), `NIRI_ARGS=--config ${niriConfig}|DESK=AlanOS:niri|TYPE=wayland|CRED=systemd-creds`);

  // 3d. Live alan-comp stops stale niri adapter, ignores pre-existing wayland-0, detects new wayland-1 + sysfs sockets,
  // exports session env to systemd --user + D-Bus, and starts desktop services (never alan-sys-compositor.service)
  const systemctlLog = path.join(tmp, 'systemctl.log');
  const dbusLog = path.join(tmp, 'dbus.log');
  const fakeSystemctl = makeFakeBin(
    binSrc,
    'systemctl',
    `#!/usr/bin/env bash
set -euo pipefail
printf '%s|WD=%s|DESK=%s|TYPE=%s|GDK=%s|SYSFS=%s|NIRI=%s\\n' "$*" "\${WAYLAND_DISPLAY:-}" "\${XDG_CURRENT_DESKTOP:-}" "\${XDG_SESSION_TYPE:-}" "\${GDK_BACKEND:-}" "\${ALAN_SYSFS_DIR:-}" "\${NIRI_SOCKET:-}" >>${JSON.stringify(systemctlLog)}
if [[ "\${1:-}" == "--user" && "\${2:-}" == "start" ]]; then
  : >${JSON.stringify(bootstrapMarker)}
fi
exit 0
`,
  );
  const fakeDbusUpdate = makeFakeBin(
    binSrc,
    'dbus-update-activation-environment',
    `#!/usr/bin/env bash
set -euo pipefail
printf '%s|WD=%s|DESK=%s|TYPE=%s|GDK=%s|SYSFS=%s|NIRI=%s\\n' "$*" "\${WAYLAND_DISPLAY:-}" "\${XDG_CURRENT_DESKTOP:-}" "\${XDG_SESSION_TYPE:-}" "\${GDK_BACKEND:-}" "\${ALAN_SYSFS_DIR:-}" "\${NIRI_SOCKET:-}" >>${JSON.stringify(dbusLog)}
exit 0
`,
  );
  const runtimeDir = fs.mkdtempSync(path.join('/tmp', 'alan-comp-rt-'));
  fs.chmodSync(runtimeDir, 0o700);
  t.after(() => fs.rmSync(runtimeDir, { recursive: true, force: true }));
  const staleWayland = await new Promise((res, rej) => {
    const s = net.createServer();
    s.once('error', rej);
    s.listen(path.join(runtimeDir, 'wayland-0'), () => res(s));
  });
  t.after(() => staleWayland.close());

  const compConfig = path.join(deployDir, 'rootfs/etc/alan-os/alan-comp.toml');
  const expectedSysfs = path.join(runtimeDir, 'alan/sys');
  const liveComp = runBash(
    startSessionScript,
    [
      '--alan-comp-bin', fakeComp, '--alan-comp-config', compConfig,
      '--with-cred-bin', testWithCred, '--systemctl-bin', fakeSystemctl,
      '--dbus-update-bin', fakeDbusUpdate, '--ready-timeout-ms', '5000', '--ready-interval-ms', '25',
      'alan-comp',
    ],
    {
      XDG_RUNTIME_DIR: runtimeDir,
      NIRI_SOCKET: '/tmp/stale-niri.sock',
      WAYLAND_DISPLAY: 'wayland-0',
      ALAN_SYSFS_DIR: '',
      TEST_BOOTSTRAP_MARKER: bootstrapMarker,
    },
  );
  assert.equal(liveComp.status, 0, liveComp.stdout + liveComp.stderr);
  assert.equal(modeOf(path.join(runtimeDir, 'alan')), 0o700);
  assert.equal(modeOf(expectedSysfs), 0o700);
  assert.equal(
    liveComp.stdout.trim(),
    `COMP_ARGS=--privileged-shell --plymouth-handover --config ${compConfig}|DESK=AlanOS:alan-comp|TYPE=wayland|WD=|NIRI=|SYSFS=${expectedSysfs}|CRED=systemd-creds`,
  );
  const expectedEnvSuffix = `WD=wayland-1|DESK=AlanOS:alan-comp|TYPE=wayland|GDK=wayland|SYSFS=${expectedSysfs}|NIRI=`;
  const sysctlLines = fs.readFileSync(systemctlLog, 'utf8').trim().split(/\r?\n/);
  assert.equal(sysctlLines.length, 4, sysctlLines.join('\n'));
  assert.match(sysctlLines[0], /^--user stop alan-sys-compositor\.service\|/);
  assert.match(sysctlLines[1], /^--user unset-environment NIRI_SOCKET WAYLAND_DISPLAY\|/);
  assert.equal(
    sysctlLines[2],
    `--user import-environment WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE GDK_BACKEND ALAN_SYSFS_DIR|${expectedEnvSuffix}`,
  );
  assert.equal(
    sysctlLines[3],
    `--user start --no-block alan-sys-host.service alan-host.service alan-gui.service|${expectedEnvSuffix}`,
  );
  assert.doesNotMatch(sysctlLines[3], /alan-sys-compositor\.service/);
  assert.equal(
    fs.readFileSync(dbusLog, 'utf8').trim(),
    `--systemd WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE GDK_BACKEND ALAN_SYSFS_DIR|${expectedEnvSuffix}`,
  );

  // 3e. Early-exiting alan-comp returns its exact exit code promptly without importing env or starting desktop units
  fs.rmSync(systemctlLog, { force: true });
  fs.rmSync(dbusLog, { force: true });
  const failStartMs = Date.now();
  const failComp = runBash(
    startSessionScript,
    [
      '--alan-comp-bin', failingComp, '--alan-comp-config', compConfig,
      '--with-cred-bin', testWithCred, '--systemctl-bin', fakeSystemctl,
      '--dbus-update-bin', fakeDbusUpdate, '--ready-timeout-ms', '5000', '--ready-interval-ms', '25',
      'alan-comp',
    ],
    { XDG_RUNTIME_DIR: runtimeDir, NIRI_SOCKET: '/tmp/stale-niri.sock', WAYLAND_DISPLAY: 'wayland-0', ALAN_SYSFS_DIR: '' },
  );
  assert.equal(failComp.status, 42);
  assert.ok(Date.now() - failStartMs < 3000, 'early-failing alan-comp must not wait for readiness timeout');
  const failSysctlLines = fs.readFileSync(systemctlLog, 'utf8').trim().split(/\r?\n/);
  assert.equal(failSysctlLines.length, 2, failSysctlLines.join('\n'));
  assert.match(failSysctlLines[0], /^--user stop alan-sys-compositor\.service\|/);
  assert.match(failSysctlLines[1], /^--user unset-environment NIRI_SOCKET WAYLAND_DISPLAY\|/);
  assert.equal(fs.existsSync(dbusLog), false);

  // 3f. Symlinked $XDG_RUNTIME_DIR/alan/sys fails closed
  const symRuntimeDir = path.join(tmp, 'sym-runtime');
  fs.mkdirSync(path.join(symRuntimeDir, 'alan'), { recursive: true, mode: 0o700 });
  fs.symlinkSync(tmp, path.join(symRuntimeDir, 'alan/sys'));
  const symRuntimeRes = runBash(
    startSessionScript,
    ['--alan-comp-bin', fakeComp, '--alan-comp-config', compConfig, '--with-cred-bin', testWithCred, '--systemctl-bin', fakeSystemctl, 'alan-comp'],
    { XDG_RUNTIME_DIR: symRuntimeDir },
  );
  assert.notEqual(symRuntimeRes.status, 0);
  assert.match(symRuntimeRes.stderr, /symlinked runtime directory/);
});

test('start-greeter.sh, lock-session.sh, --local-alan-greeter-bin, and host-only --auto-login-user enforce fail-closed contracts', async (t) => {
  const tmp = makeTmpDir(t, 'alan-os-boot-greeter-');
  const binDir = path.join(tmp, 'bins');
  fs.mkdirSync(binDir, { recursive: true });

  const fakeComp = makeFakeBin(binDir, 'alan-comp', '#!/usr/bin/env bash\nprintf "COMP:%s\\n" "$*"\n');
  const fakeGreeter = makeFakeBin(binDir, 'alan-greeter', '#!/usr/bin/env bash\nprintf "GREETER:%s\\n" "$*"\n');
  const fakeTuigreet = makeFakeBin(binDir, 'tuigreet', '#!/usr/bin/env bash\nprintf "TUIGREET:%s\\n" "$*"\n');
  const absentComp = path.join(tmp, 'absent-alan-comp');
  const absentGreeter = path.join(tmp, 'absent-alan-greeter');

  // 1. start-greeter.sh launches graphical alan-comp --greeter --plymouth-handover -- alan-greeter when both exist
  const dryGraphical = runBash(startGreeterScript, [
    '--dry-run', '--default-compositor', 'alan-comp',
    '--alan-comp-bin', fakeComp, '--alan-greeter-bin', fakeGreeter, '--tuigreet-bin', fakeTuigreet,
  ]);
  assert.equal(dryGraphical.status, 0, dryGraphical.stdout + dryGraphical.stderr);
  assertMatches(dryGraphical.stdout, [
    /greeter=alan-greeter exec:/,
    /--greeter --plymouth-handover --/,
    /--mode greeter --default-compositor alan-comp --session-launcher \/usr\/libexec\/alan-os\/start-session\.sh/,
  ]);

  const liveGraphical = runBash(startGreeterScript, [
    '--default-compositor', 'niri',
    '--alan-comp-bin', fakeComp, '--alan-greeter-bin', fakeGreeter, '--tuigreet-bin', fakeTuigreet,
  ]);
  assert.equal(liveGraphical.status, 0, liveGraphical.stdout + liveGraphical.stderr);
  assert.equal(
    liveGraphical.stdout.trim(),
    `COMP:--greeter --plymouth-handover -- ${fakeGreeter} --mode greeter --default-compositor niri --session-launcher /usr/libexec/alan-os/start-session.sh`,
  );

  // 2. Fallback to tuigreet ONLY when alan-comp or alan-greeter is absent
  const fallbackNoGreeter = runBash(startGreeterScript, [
    '--default-compositor', 'alan-comp',
    '--alan-comp-bin', fakeComp, '--alan-greeter-bin', absentGreeter, '--tuigreet-bin', fakeTuigreet,
  ]);
  assert.equal(fallbackNoGreeter.status, 0, fallbackNoGreeter.stdout + fallbackNoGreeter.stderr);
  assert.match(
    fallbackNoGreeter.stdout.trim(),
    /^TUIGREET:--time --remember --remember-session --asterisks --sessions \/usr\/share\/wayland-sessions --cmd \/usr\/libexec\/alan-os\/start-session\.sh alan-comp$/,
  );

  const fallbackNoComp = runBash(startGreeterScript, [
    '--default-compositor', 'alan-comp',
    '--alan-comp-bin', absentComp, '--alan-greeter-bin', fakeGreeter, '--tuigreet-bin', fakeTuigreet,
  ]);
  assert.equal(fallbackNoComp.status, 0, fallbackNoComp.stdout + fallbackNoComp.stderr);
  assert.match(
    fallbackNoComp.stdout.trim(),
    /^TUIGREET:.*--cmd \/usr\/libexec\/alan-os\/start-session\.sh niri$/,
  );

  // 3. Symlinked alan-greeter or missing tuigreet fails closed (never silently downgrades on symlink)
  const symGreeter = path.join(tmp, 'sym-greeter');
  fs.symlinkSync(fakeGreeter, symGreeter);
  const symGreeterRes = runBash(startGreeterScript, [
    '--alan-comp-bin', fakeComp, '--alan-greeter-bin', symGreeter, '--tuigreet-bin', fakeTuigreet,
  ]);
  assert.notEqual(symGreeterRes.status, 0);
  assert.match(symGreeterRes.stderr, /non-symlink regular file/);

  const noTuigreet = runBash(startGreeterScript, [
    '--alan-comp-bin', absentComp, '--alan-greeter-bin', absentGreeter, '--tuigreet-bin', path.join(tmp, 'missing-tuigreet'),
  ]);
  assert.notEqual(noTuigreet.status, 0);
  assert.match(noTuigreet.stderr, /tuigreet fallback binary is not installed/);

  // 4. lock-session.sh dry-run, missing/symlink fail-closed, and single-instance flock concurrency guard
  const lockRuntime = path.join(tmp, 'lock-runtime');
  fs.mkdirSync(lockRuntime, { mode: 0o700 });
  const dryLock = runBash(
    lockSessionScript,
    ['--dry-run', '--alan-greeter-bin', fakeGreeter],
    { XDG_RUNTIME_DIR: lockRuntime },
  );
  assert.equal(dryLock.status, 0, dryLock.stdout + dryLock.stderr);
  assertMatches(dryLock.stdout, [/lock-session flock=.*\/alan\/lock\.flock/, /--mode lock/]);

  const missingLockGreeter = runBash(lockSessionScript, ['--alan-greeter-bin', absentGreeter], { XDG_RUNTIME_DIR: lockRuntime });
  assert.notEqual(missingLockGreeter.status, 0);
  assert.match(missingLockGreeter.stderr, /alan-greeter binary is not installed/);

  const symLockFile = path.join(tmp, 'sym-lock.flock');
  fs.symlinkSync(path.join(tmp, 'target.flock'), symLockFile);
  const symLockRes = runBash(lockSessionScript, ['--dry-run', '--alan-greeter-bin', fakeGreeter, '--lock-file', symLockFile]);
  assert.notEqual(symLockRes.status, 0);
  assert.match(symLockRes.stderr, /symlinked lock file/);

  // Single-instance flock test (uses native flock if present, else a deterministic test stub)
  const lockLog = path.join(tmp, 'lock-invocations.log');
  const lockGate = path.join(tmp, 'lock-release.gate');
  const slowGreeter = makeFakeBin(
    binDir,
    'slow-alan-greeter',
    `#!/usr/bin/env bash
set -euo pipefail
printf 'RUN:%s\\n' "$*" >>${JSON.stringify(lockLog)}
deadline=$((SECONDS + 5))
while [[ ! -f ${JSON.stringify(lockGate)} && SECONDS -lt deadline ]]; do
  sleep 0.05
done
`,
  );
  const nativeFlock = spawnSync('sh', ['-c', 'command -v flock'], { encoding: 'utf8' }).stdout.trim();
  const busySentinel = path.join(tmp, 'flock-busy.marker');
  const flockBin = nativeFlock || makeFakeBin(
    binDir,
    'mock-flock',
    `#!/usr/bin/env bash
set -euo pipefail
if mkdir ${JSON.stringify(busySentinel)} 2>/dev/null; then
  exit 0
fi
exit 1
`,
  );
  const lockFile = path.join(lockRuntime, 'alan/lock.flock');
  const firstLock = spawn('bash', [lockSessionScript, '--alan-greeter-bin', slowGreeter, '--lock-file', lockFile, '--flock-bin', flockBin], {
    cwd: repoRoot, encoding: 'utf8',
  });
  const waitStart = Date.now();
  while (!fs.existsSync(lockLog) && Date.now() - waitStart < 3000) {
    await new Promise((r) => setTimeout(r, 25));
  }
  assert.equal(fs.existsSync(lockLog), true, 'first lock-session must launch alan-greeter --mode lock');

  const secondLock = runBash(lockSessionScript, ['--alan-greeter-bin', slowGreeter, '--lock-file', lockFile, '--flock-bin', flockBin]);
  assert.equal(secondLock.status, 0, secondLock.stdout + secondLock.stderr);
  assert.match(secondLock.stderr, /already active/);

  fs.writeFileSync(lockGate, 'unlock\n');
  assert.equal(await new Promise((resolve) => firstLock.on('close', (rc) => resolve(rc))), 0);
  assert.deepEqual(fs.readFileSync(lockLog, 'utf8').trim().split(/\r?\n/), ['RUN:--mode lock']);

  // 5. --local-alan-greeter-bin installs on desktop, ignored on workstation, symlink rejected
  const greeterImg = path.join(tmp, 'desktop-with-greeter');
  assembleRoot({ sku: 'desktop', mode: 'image', root: greeterImg, greeterBin: fakeGreeter });
  assert.equal(modeOf(path.join(greeterImg, 'usr/bin/alan-greeter')), 0o755);

  const wsGreeterImg = path.join(tmp, 'ws-ignores-greeter');
  assembleRoot({ sku: 'workstation', mode: 'image', root: wsGreeterImg, greeterBin: fakeGreeter });
  assert.equal(fs.existsSync(path.join(wsGreeterImg, 'usr/bin/alan-greeter')), false);

  const symGreeterInstall = assembleRoot({ sku: 'desktop', mode: 'image', root: path.join(tmp, 'sym-greeter-img'), greeterBin: symGreeter, expectOk: false });
  assert.notEqual(symGreeterInstall.status, 0);
  assert.match(symGreeterInstall.stderr, /must not be a symlink/);

  // 6. --auto-login-user + --confirm-luks-single-user fail-closed matrix
  // 6a. Forbidden in --mode image
  const imgAutologin = assembleRoot({
    sku: 'desktop', mode: 'image', root: path.join(tmp, 'img-autologin'),
    autoLoginUser: 'alice', confirmLuksSingleUser: true, expectOk: false,
  });
  assert.notEqual(imgAutologin.status, 0);
  assert.match(imgAutologin.stderr, /forbidden in --mode image/);

  // 6b. Forbidden on workstation SKU
  const wsAutologin = assembleRoot({
    sku: 'workstation', mode: 'host', tpm2: 'disabled', root: path.join(tmp, 'ws-autologin'),
    autoLoginUser: 'alice', confirmLuksSingleUser: true, expectOk: false,
  });
  assert.notEqual(wsAutologin.status, 0);
  assert.match(wsAutologin.stderr, /only supported for --sku desktop/);

  // 6c. Forbidden without --confirm-luks-single-user
  const noConfirm = assembleRoot({
    sku: 'desktop', mode: 'host', tpm2: 'disabled', root: path.join(tmp, 'host-no-confirm'),
    autoLoginUser: 'alice', confirmLuksSingleUser: false, expectOk: false,
  });
  assert.notEqual(noConfirm.status, 0);
  assert.match(noConfirm.stderr, /--confirm-luks-single-user/);

  // 6d. --confirm-luks-single-user alone fails closed
  const confirmOnly = assembleRoot({
    sku: 'desktop', mode: 'host', tpm2: 'disabled', root: path.join(tmp, 'host-confirm-only'),
    confirmLuksSingleUser: true, expectOk: false,
  });
  assert.notEqual(confirmOnly.status, 0);
  assert.match(confirmOnly.stderr, /requires --auto-login-user/);

  // 6e. Invalid usernames, root, and greeter rejected fail-closed
  for (const badUser of ['Alice', '-evil', 'bad user', 'root', 'greeter']) {
    const res = assembleRoot({
      sku: 'desktop', mode: 'host', tpm2: 'disabled', root: path.join(tmp, `bad-user-${badUser.replace(/[^a-z0-9]/gi, '_')}`),
      autoLoginUser: badUser, confirmLuksSingleUser: true, dryRun: true, expectOk: false,
    });
    assert.notEqual(res.status, 0, `expected --auto-login-user ${badUser} to fail closed`);
  }

  // 6f. Nonexistent account in staged etc/passwd fails closed in live host assembly
  const missingUserRoot = path.join(tmp, 'host-missing-user');
  fs.mkdirSync(path.join(missingUserRoot, 'etc'), { recursive: true });
  fs.writeFileSync(path.join(missingUserRoot, 'etc/passwd'), 'root:x:0:0:root:/root:/bin/bash\n');
  const missingUserRes = assembleRoot({
    sku: 'desktop', mode: 'host', tpm2: 'disabled', root: missingUserRoot,
    autoLoginUser: 'alice', confirmLuksSingleUser: true, expectOk: false,
  });
  assert.notEqual(missingUserRes.status, 0);
  assert.match(missingUserRes.stderr, /does not exist/);

  // 6g. Valid host-only single-user LUKS2 autologin emits [initial_session] while preserving [default_session]
  const validAutologinRoot = path.join(tmp, 'host-valid-autologin');
  fs.mkdirSync(path.join(validAutologinRoot, 'etc'), { recursive: true });
  fs.writeFileSync(path.join(validAutologinRoot, 'etc/passwd'), 'root:x:0:0:root:/root:/bin/bash\nalice:x:1000:1000:Alice:/home/alice:/bin/bash\n');
  assembleRoot({
    sku: 'desktop', mode: 'host', tpm2: 'disabled', compositor: 'alan-comp', root: validAutologinRoot,
    autoLoginUser: 'alice', confirmLuksSingleUser: true,
  });
  const greetdHostCfg = fs.readFileSync(path.join(validAutologinRoot, 'etc/greetd/config.toml'), 'utf8');
  assertMatches(greetdHostCfg, [
    /^\[default_session\]$/m,
    /^command = "\/usr\/libexec\/alan-os\/start-greeter\.sh --default-compositor alan-comp"$/m,
    /^user = "greeter"$/m,
    /^\[initial_session\]$/m,
    /^command = "\/usr\/libexec\/alan-os\/start-session\.sh alan-comp"$/m,
    /^user = "alice"$/m,
  ]);
  assert.match(fs.readFileSync(path.join(validAutologinRoot, 'etc/alan-os/assembly.env'), 'utf8'), /^ALAN_OS_AUTO_LOGIN_USER=alice$/m);
  verifyHostJson(['--expect-sku', 'desktop', '--allow-no-tpm2', '--root', validAutologinRoot], { expectOk: true });

  // 6h. verify-host.sh --image-check fails closed if [initial_session] is illegally baked into an image root
  fs.appendFileSync(path.join(greeterImg, 'etc/greetd/config.toml'), '\n[initial_session]\ncommand = "/usr/libexec/alan-os/start-session.sh niri"\nuser = "alice"\n');
  const bakedAutologinFail = verifyHostJson(['--image-check', '--expect-sku', 'desktop', '--root', greeterImg], { expectOk: false });
  assert.equal(bakedAutologinFail.checks.sku_units?.status, 'FAIL');
});
