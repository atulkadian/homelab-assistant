#!/usr/bin/env bash
# Builds the bot, then installs it as a service or updates it.
# Run it as your normal user. It uses sudo where it needs to.
#
#   ./deploy/install.sh                  uses config.toml
#   ./deploy/install.sh path/to/file     uses another settings file
#
# To take the bot token from Doppler, set DOPPLER_PROJECT. See the README.

set -euo pipefail

config=${1:+$(realpath "$1")}
cd "$(dirname "$0")/.."

own_server=no
if [[ -z $config && -f config.toml ]]; then
  config=config.toml
elif [[ -z $config ]]; then
  # Without a config.toml, this sets up the server that this repo belongs to.
  own_server=yes
  config=servers/homelab.toml
  DOPPLER_PROJECT=${DOPPLER_PROJECT:-server}
fi
[[ -f $config ]] || { echo "There is no file $config." >&2; exit 1; }
echo "== Using the settings in $config"

etc=/etc/homelab-assistant
save_token() { # writes what it reads to a file that only root can read
  sudo sh -c "umask 077; cat > $etc/token.env.new && mv $etc/token.env.new $etc/token.env"
}

echo "== Getting the token"
sudo mkdir -p "$etc"
# Fetched now and not at every start, so the bot can start without internet.
if [[ -n ${DOPPLER_PROJECT:-} ]] && command -v doppler >/dev/null &&
  secrets=$(doppler secrets download --no-file --no-fallback --format env \
    --project "$DOPPLER_PROJECT" --config "${DOPPLER_CONFIG:-prd}") &&
  grep -q '^TELOXIDE_TOKEN=' <<<"$secrets"; then
  grep -E '^(TELOXIDE_TOKEN|HOMELAB_ASSISTANT_ALLOWED_USERS)=' <<<"$secrets" | save_token
  echo "Saved from Doppler."
elif sudo test -s "$etc/token.env"; then
  echo "Keeping the token that is already on this server."
elif [[ $own_server == yes ]]; then
  echo "Copy config.example.toml to config.toml, change it, and run this again." >&2
  exit 1
elif [[ -t 0 ]]; then
  read -rsp "Paste the bot token from BotFather (it won't show): " token
  echo
  echo "TELOXIDE_TOKEN=$token" | save_token
else
  echo "No token found. Run this in a terminal, so it can ask for one." >&2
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
sudo mkdir -p /usr/local/lib/homelab-assistant
sudo install -m 755 deploy/*-helper.sh /usr/local/lib/homelab-assistant/
sudo install -m 644 deploy/*.service deploy/*.socket /etc/systemd/system/
sudo install -D -m 644 deploy/sysusers.conf /etc/sysusers.d/homelab-assistant.conf
sudo systemd-sysusers
sudo systemctl daemon-reload

echo "== Starting"
started=$(date +%s)
sudo systemctl enable --now homelab-assistant-apps.socket homelab-assistant
# Without allow_actions, nothing on the server carries out actions.
if grep -qE '^allow_actions *= *true' "$config"; then
  sudo systemctl enable --now homelab-assistant-actions.socket
else
  sudo systemctl disable --now homelab-assistant-actions.socket 2>/dev/null || true
fi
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
