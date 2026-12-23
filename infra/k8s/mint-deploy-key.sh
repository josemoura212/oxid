#!/usr/bin/env bash
# Gives the deploy workflow its way into the cluster: an SSH key that can open one
# forward, to the API on the node's loopback, and nothing else.
#
#   ./infra/k8s/mint-deploy-key.sh <ssh host>
#
# `<ssh host>` is how your own ssh reaches the node, as root or as an account whose
# sudo asks for no password. The private key goes from a temporary directory
# straight to GitHub, so it is never printed. Running this again replaces the key.
set -euo pipefail

NODE="${1:?usage: mint-deploy-key.sh <ssh host>}"
ACCOUNT=oxid-deploy
ENVIRONMENT=production

# The key goes to the environment, and a workflow edited on any branch this
# environment answers to can read it. Checked and never changed from here: writing
# the policy would also reset the reviewers and the wait timer.
policy=$(gh api "repos/{owner}/{repo}/environments/$ENVIRONMENT/deployment-branch-policies" \
  --jq '.branch_policies[] | "\(.type) \(.name)"')
if [ "$policy" != "branch main" ]; then
  echo "Limit the $ENVIRONMENT environment to the main branch (Settings > Environments), then try again." >&2
  exit 1
fi

workdir=$(mktemp -d)
trap 'rm -rf "$workdir"' EXIT

# What ssh connects to once the aliases in ~/.ssh/config are applied.
resolved=$(ssh -G "$NODE")
host=$(awk '$1 == "hostname" { print $2 }' <<<"$resolved")
port=$(awk '$1 == "port" { print $2 }' <<<"$resolved")

# From the host keys you already trust. `ssh-keyscan` would accept whatever
# answers right now.
entry="$host"
if [ "$port" != 22 ]; then entry="[$host]:$port"; fi
if ! ssh-keygen -F "$entry" >"$workdir/found"; then
  echo "No known host key for $NODE. Connect to it once with ssh, then try again." >&2
  exit 1
fi
grep -v '^#' "$workdir/found" >"$workdir/known_hosts"

ssh-keygen -q -t ed25519 -N '' -C "$ACCOUNT" -f "$workdir/key"

# `restrict` turns everything off and the forward comes back for one destination.
# `permitlisten` has no "none": a port only root can bind refuses the reverse
# direction. The forced command is for a node whose sftp runs inside sshd, where
# the account's shell never gets to refuse it. The file belongs to root, so the
# account cannot widen its own access.
options='restrict,command="/bin/false",port-forwarding,permitopen="127.0.0.1:6443",permitlisten="127.0.0.1:1"'
setup="
  set -eu
  id $ACCOUNT >/dev/null 2>&1 || useradd --system --shell /usr/sbin/nologin --home-dir /home/$ACCOUNT $ACCOUNT
  install -d -m 755 /home/$ACCOUNT /home/$ACCOUNT/.ssh
  printf '%s\n' '$options $(<"$workdir/key.pub")' >/home/$ACCOUNT/.ssh/authorized_keys
  chmod 644 /home/$ACCOUNT/.ssh/authorized_keys

  # \`permitopen\` only covers TCP: a forward to a Unix socket has to be refused by
  # sshd itself. Reloaded only when the whole configuration still parses.
  conf=/etc/ssh/sshd_config.d/60-$ACCOUNT.conf
  printf 'Match User %s\n  AllowStreamLocalForwarding no\n' $ACCOUNT >\$conf
  if ! /usr/sbin/sshd -t; then rm -f \$conf; exit 1; fi
  if ! /usr/sbin/sshd -T -C user=$ACCOUNT,host=localhost,addr=127.0.0.1 | grep -x 'allowstreamlocalforwarding no' >/dev/null; then
    echo 'sshd does not read /etc/ssh/sshd_config.d on this node.' >&2
    exit 1
  fi
  systemctl reload ssh 2>/dev/null || systemctl reload sshd
"
ssh "$NODE" 'if [ "$(id -u)" = 0 ]; then exec sh -s; else exec sudo -n sh -s; fi' <<<"$setup"

# Proves the way in works before the workflow depends on it. Any HTTP status will
# do: an anonymous request is refused, and that already is the API answering.
target="ssh://$ACCOUNT@$host:$port"
ssh -fN -M -S "$workdir/control" -i "$workdir/key" \
  -o BatchMode=yes -o ExitOnForwardFailure=yes -o IdentitiesOnly=yes \
  -o StrictHostKeyChecking=yes -o UserKnownHostsFile="$workdir/known_hosts" \
  -L 127.0.0.1:26443:127.0.0.1:6443 "$target"
status=$(curl -sk --max-time 10 -o /dev/null -w '%{http_code}' https://127.0.0.1:26443/version || true)
ssh -S "$workdir/control" -O exit "$target" 2>/dev/null
if [ "$status" = 000 ]; then
  echo "The tunnel opened but the cluster API did not answer. Nothing was sent to GitHub." >&2
  exit 1
fi

gh secret set DEPLOY_SSH_KEY --env "$ENVIRONMENT" <"$workdir/key"
gh secret set DEPLOY_SSH_KNOWN_HOSTS --env "$ENVIRONMENT" <"$workdir/known_hosts"
gh secret set DEPLOY_SSH_TARGET --env "$ENVIRONMENT" --body "$target"

echo "Done. The next deploy goes through the tunnel." >&2
