#!/usr/bin/env bash
# Restrict the GCP firewall for the virtax host to the current public IP.
#
# Usage:
#   ./scripts/gcp-firewall-setup.sh --check   # show current rules and planned changes only
#   ./scripts/gcp-firewall-setup.sh --apply   # apply the firewall changes
#
# Environment overrides:
#   PROJECT=skilled-text-399 ZONE=us-central1-a INSTANCE=virtax-host
#   NETWORK=default TAG=virtax-host
#   SSH_RULE=default-allow-ssh RDP_RULE=default-allow-rdp
#   ICMP_RULE=default-allow-icmp VIRTAX_RULE=allow-virtax-me

set -euo pipefail

PROJECT="${PROJECT:-skilled-text-399}"
ZONE="${ZONE:-us-central1-a}"
INSTANCE="${INSTANCE:-virtax-host}"
NETWORK="${NETWORK:-default}"
TAG="${TAG:-virtax-host}"

SSH_RULE="${SSH_RULE:-default-allow-ssh}"
RDP_RULE="${RDP_RULE:-default-allow-rdp}"
ICMP_RULE="${ICMP_RULE:-default-allow-icmp}"
VIRTAX_RULE="${VIRTAX_RULE:-allow-virtax-me}"

MODE="${1:---check}"
case "$MODE" in
  --check|--apply) ;;
  -h|--help)
    sed -n '2,15p' "$0"
    exit 0
    ;;
  *)
    echo "Usage: $0 [--check|--apply]" >&2
    exit 2
    ;;
esac

die() {
  echo "ERROR: $*" >&2
  exit 1
}

run() {
  printf '+'
  printf ' %q' "$@"
  printf '\n'
  if [[ "$MODE" == "--apply" ]]; then
    "$@"
  fi
}

rule_exists() {
  gcloud compute firewall-rules describe "$1" \
    --project="$PROJECT" >/dev/null 2>&1
}

instance_has_tag() {
  gcloud compute instances describe "$INSTANCE" \
    --zone="$ZONE" \
    --project="$PROJECT" \
    --format='value(tags.items)' 2>/dev/null | grep -qw "$TAG"
}

command -v gcloud >/dev/null 2>&1 || die "gcloud not found. Install Google Cloud SDK first."
command -v curl >/dev/null 2>&1 || die "curl not found."

ACCOUNT="$(gcloud auth list --filter=status:ACTIVE --format='value(account)' 2>/dev/null | head -n 1 || true)"
[[ -n "$ACCOUNT" ]] || die "No active gcloud account. Run: gcloud auth login"

gcloud compute instances describe "$INSTANCE" \
  --zone="$ZONE" \
  --project="$PROJECT" \
  --format='value(name)' >/dev/null \
  || die "Instance $INSTANCE not found in $ZONE (project $PROJECT)."

MYIP="$(curl -4 -fsS --max-time 10 https://api.ipify.org 2>/dev/null || true)"
if [[ -z "$MYIP" ]]; then
  MYIP="$(curl -4 -fsS --max-time 10 https://ifconfig.me 2>/dev/null || true)"
fi
MYIP="${MYIP//[$'\r\n']/}"
[[ "$MYIP" =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}$ ]] || die "Could not determine a valid IPv4 public address (got: '$MYIP')."

echo "Active account : $ACCOUNT"
echo "Project        : $PROJECT"
echo "Instance       : $INSTANCE ($ZONE)"
echo "Public IP      : $MYIP"
echo "Source range   : $MYIP/32"
echo "Mode           : ${MODE#--}"
if [[ "$MODE" == "--check" ]]; then
  echo
  echo "CHECK ONLY: no GCP resources will be changed."
fi

echo
echo "== Current firewall rules =="
gcloud compute firewall-rules list \
  --project="$PROJECT" \
  --format="table(name,direction,allowed,sourceRanges,priority,targetTags)"

echo
echo "== Planned actions =="

# 1. Restrict SSH to this public IP (or create a tagged rule if missing).
if rule_exists "$SSH_RULE"; then
  run gcloud compute firewall-rules update "$SSH_RULE" \
    --project="$PROJECT" \
    --source-ranges="$MYIP/32"
else
  run gcloud compute firewall-rules create allow-ssh-me \
    --project="$PROJECT" \
    --direction=INGRESS \
    --allow=tcp:22 \
    --source-ranges="$MYIP/32" \
    --target-tags="$TAG" \
    --network="$NETWORK"
fi

# 2. RDP is not needed on Linux; remove it if present.
if rule_exists "$RDP_RULE"; then
  run gcloud compute firewall-rules delete "$RDP_RULE" \
    --project="$PROJECT" \
    --quiet
else
  echo "skip: RDP rule $RDP_RULE does not exist"
fi

# 3. Restrict ICMP/ping to this public IP (still optional; delete if unwanted).
if rule_exists "$ICMP_RULE"; then
  run gcloud compute firewall-rules update "$ICMP_RULE" \
    --project="$PROJECT" \
    --source-ranges="$MYIP/32"
else
  echo "skip: ICMP rule $ICMP_RULE does not exist"
fi

# 4. Make sure the VM has the target tag used by the virtax rule.
if instance_has_tag; then
  echo "skip: VM already has tag $TAG"
else
  run gcloud compute instances add-tags "$INSTANCE" \
    --zone="$ZONE" \
    --project="$PROJECT" \
    --tags="$TAG"
fi

# 5. Open virtax ports from this public IP only, on tagged VMs.
if rule_exists "$VIRTAX_RULE"; then
  run gcloud compute firewall-rules update "$VIRTAX_RULE" \
    --project="$PROJECT" \
    --source-ranges="$MYIP/32"
else
  run gcloud compute firewall-rules create "$VIRTAX_RULE" \
    --project="$PROJECT" \
    --direction=INGRESS \
    --allow=tcp:7400,tcp:80,tcp:443,tcp:30000-32767,udp:30000-32767 \
    --source-ranges="$MYIP/32" \
    --target-tags="$TAG" \
    --network="$NETWORK"
fi

echo
if [[ "$MODE" == "--check" ]]; then
  echo "Check complete. Re-run with --apply to execute these commands."
  exit 0
fi

echo "== Final firewall rules =="
gcloud compute firewall-rules list \
  --project="$PROJECT" \
  --format="table(name,direction,allowed,sourceRanges,priority,targetTags)"

echo
echo "== VM tags =="
gcloud compute instances describe "$INSTANCE" \
  --zone="$ZONE" \
  --project="$PROJECT" \
  --format='value(tags.items)'

echo
echo "Firewall changes applied."
echo "Now test a NEW SSH connection from another terminal:"
echo "  ssh virtax-worker 'echo ssh-ok'"
echo
echo "If your public IP changes later and SSH stops working, run this script"
echo "again with --apply from a terminal that still has access, or use GCP"
echo "Console/Cloud Shell to update the source ranges."
