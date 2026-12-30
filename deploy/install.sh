#!/usr/bin/env bash
# Builds the bot, then installs it as a service or updates it.
# Run it as your normal user. It uses sudo where it needs to.
#
#   ./deploy/install.sh                      my server
#   ./deploy/install.sh servers/yours.toml   another server
#
# If Doppler is set up, the bot token comes from there: from the project
# `server`, or the one named in DOPPLER_PROJECT. Otherwise the script uses the
# token already in /etc/homelab-assistant/token.env.

set -euo pipefail

config=$(realpath "${1:-"$(dirname "$0")/../servers/homelab.toml"}")
[[ -f $config ]] || { echo "There is no file $config." >&2; exit 1; }
cd "$(dirname "$0")/.."

etc=/etc/homelab-assistant
project=${DOPPLER_PROJECT:-server}
environment=${DOPPLER_CONFIG:-prd}

echo "== Getting the token"
sudo mkdir -p "$etc"
# Fetched now and not at every start, so the bot can start without internet.
if command -v doppler >/dev/null &&
  secrets=$(doppler secrets download --no-file --no-fallback --format env \
    --project "$project" --config "$environment") &&
  grep -q '^TELOXIDE_TOKEN=' <<<"$secrets"; then
  grep -E '^(TELOXIDE_TOKEN|HOMELAB_ASSISTANT_ALLOWED_USERS)=' <<<"$secrets" |
    sudo sh -c "umask 077; cat > $etc/token.env.new && mv $etc/token.env.new $etc/token.env"
  echo "Saved from Doppler."
elif sudo test -s "$etc/token.env"; then
  echo "Doppler didn't give a token. Keeping the one already on this server."
else
  echo "No token found. See \"Install on a server\" in the README." >&2
  exit 1
fi

# The bot is built inside Docker, so the server doesn't need Rust.
if ! command -v docker >/dev/null; then
  echo "== Installing Docker, with its official script"
  mkdir -p target
  curl -fsSL https://get.docker.com -o target/get-docker.sh
  sudo sh target/get-docker.sh
fi
docker=(docker)
# A user who isn't in the docker group needs sudo.
docker info >/dev/null 2>&1 || docker=(sudo docker)

echo "== Building (slow the first time)"
"${docker[@]}" run --rm -u "$(id -u):$(id -g)" -e CARGO_HOME=/src/target/cargo \
  -v "$PWD":/src -w /src rust:1-slim-trixie cargo build --release --locked

echo "== Installing the bot"
# Stopped first, so that systemd can create the bot's user.
sudo systemctl stop homelab-assistant 2>/dev/null || true
sudo install -m 755 target/release/homelab-assistant /usr/local/bin/homelab-assistant
sudo install -m 644 "$config" "$etc/config.toml"
sudo install -m 644 deploy/*.service deploy/*.socket /etc/systemd/system/
sudo install -D -m 644 deploy/sysusers.conf /etc/sysusers.d/homelab-assistant.conf
sudo systemd-sysusers
sudo systemctl daemon-reload

echo "== Starting"
started=$(date +%s)
sudo systemctl enable --now homelab-assistant-apps.socket homelab-assistant
for _ in $(seq 30); do
  if sudo journalctl -u homelab-assistant --since "@$started" | grep "bot started" >/dev/null; then
    echo "The bot is running. Send it /status."
    exit 0
  fi
  sleep 1
done
echo "The bot hasn't started yet. Its log:" >&2
sudo journalctl -u homelab-assistant --since "@$started" --no-pager | tail -n 20 >&2
exit 1
