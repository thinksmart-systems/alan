# Self-Hosted Cloud Linux Workstation (L0)

Reproducible deployment templates for running a dedicated, always-on `alan9`
Workstation Host (`ADR-0072` / `ADR-0073`) on any Linux VM (`x86_64` or
`aarch64`) with zero Alan Cloud account requirement.

## Contents

- `alan-workstation.service`: `systemd` unit running
  `alan host serve --remote --no-stdin-eof --no-auto-mount` as dedicated
  non-root user `alan` with `0700` persistent state under `/var/lib/alan`.
- `bootstrap.sh`: Installs Chromium, rootless container tooling, verified
  released `alan` binary (or `--local-bin` for pre-release testing), and starts
  `alan-workstation.service`.
- `iroh-relay/`: Optional stateless `iroh-relay` template (`iroh-relay.toml.example`,
  `alan-iroh-relay.service`, `docker-compose.yml`) with built-in Let's Encrypt TLS,
  `EndpointId` allowlist access control, `iroh-relay-v3` enforcement, and per-client
  rate limits.

## Google Cloud Provisioning Example

### 1. Create firewall rule (UDP direct QUIC; zero unauthenticated HTTP ports)

```bash
gcloud compute firewall-rules create alan-workstation-allow-iroh \
  --direction=INGRESS \
  --action=ALLOW \
  --rules=udp:1024-65535 \
  --target-tags=alan-workstation \
  --description="Allow direct Iroh QUIC/UDP connections to Alan Cloud Workstation"
```

If co-hosting `iroh-relay` with built-in Let's Encrypt TLS and QUIC address
discovery, point a DNS-only `A` record (`proxied: false`) at your VM's static IP
and also allow `tcp:80,tcp:443,udp:3478,udp:7842` on tag `alan-workstation`.

### 2. Provision a persistent data disk and VM

> **OS / glibc requirement:** Official Linux GitHub Release binaries are built on
> Ubuntu 24.04 and require `glibc >= 2.39`. Use Debian 13 (`debian-13` /
> `debian-13-arm64`, glibc 2.41 with native `.deb` Chromium) or Ubuntu 24.04+.

**Option A — Singapore ARM64 (`t2a-standard-2`: 2 dedicated ARM64 vCPU / 8 GiB, ~$56/mo compute):**

```bash
ZONE=asia-southeast1-b
gcloud compute disks create alan-workstation-data \
  --zone="$ZONE" --type=pd-balanced --size=50GB

gcloud compute instances create alan-workstation-sg \
  --zone="$ZONE" \
  --machine-type=t2a-standard-2 \
  --image-family=debian-13-arm64 --image-project=debian-cloud \
  --boot-disk-size=20GB --boot-disk-type=pd-balanced \
  --disk=name=alan-workstation-data,device-name=alan-data,mode=rw \
  --tags=alan-workstation \
  --scopes=cloud-platform
```

**Option B — Taiwan x86_64 (`e2-standard-2`: 2 vCPU / 8 GiB, ~$58/mo compute):**

```bash
ZONE=asia-east1-b
gcloud compute disks create alan-workstation-data \
  --zone="$ZONE" --type=pd-balanced --size=50GB

gcloud compute instances create alan-workstation-tw \
  --zone="$ZONE" \
  --machine-type=e2-standard-2 \
  --image-family=debian-13 --image-project=debian-cloud \
  --boot-disk-size=20GB --boot-disk-type=pd-balanced \
  --disk=name=alan-workstation-data,device-name=alan-data,mode=rw \
  --tags=alan-workstation \
  --scopes=cloud-platform
```

> **Cost guardrail:** Configure a GCP Budget Alert (for example $50 / $80 / $95
> against a $100/month credit) in Cloud Billing -> Budgets & alerts before
> leaving the instance unattended. Keep bulk media/book blobs off Compute Engine
> egress.

### 3. Mount persistent disk & bootstrap

On the VM:

```bash
# Format once on first boot, then mount at /var/lib/alan
sudo mkfs.ext4 -m 0 -E lazy_itable_init=0,lazy_journal_init=0,discard /dev/disk/by-id/google-alan-data
sudo mkdir -p /var/lib/alan
echo '/dev/disk/by-id/google-alan-data /var/lib/alan ext4 discard,defaults,nofail 0 2' | sudo tee -a /etc/fstab
sudo mount -a

sudo bash bootstrap.sh --version beta
```

### 4. Pair Mac, Linux (`officelab`), and iPhone

On the VM:

```bash
alan-cloud remote pair
```

On your client device:

```bash
alan remote pair --join "<alan-pair-v1:...>" --companion
alan attach --remote alan-workstation
```

### 5. Backup & rollback

Take an online persistent-disk snapshot before major upgrades:

```bash
gcloud compute snapshots create "alan-data-$(date +%Y%m%d)" \
  --source-disk=alan-workstation-data --source-disk-zone="$ZONE"
```
