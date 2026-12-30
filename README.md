# homelab-assistant

A small Telegram bot for checking on a Linux server from your phone. It answers only the Telegram accounts you list, and only in a private chat.

| Command | What it does |
|---|---|
| `/status` | Problems first, then processor, memory, disks, temperature, battery, charger and power use |
| `/apps` | Docker containers: failing ones first, then running and stopped |
| `/help` | Lists the commands |

## Try it

You need Rust 1.95 or newer.

1. Message [@BotFather](https://t.me/BotFather) on Telegram, send `/newbot`, and keep the token it gives you. Use a new bot: two programs can't share one token.
2. Copy the example settings: `cp config.example.toml config.toml`
3. Start the bot. This asks for the token without showing it or saving it in your shell history:

   ```sh
   read -rs TELOXIDE_TOKEN && export TELOXIDE_TOKEN
   HOMELAB_ASSISTANT_CONFIG=config.toml cargo run
   ```

4. Send your bot any message. It won't answer yet, but the log shows your `user_id`.
5. Put that number in `allowed_users` in `config.toml`, restart the bot, and send `/status`.

This works on a Mac too, except for the battery, charger and power use, which are read from Linux.

## About the power numbers

- **Whole machine** comes from the battery, so it only shows while a laptop is unplugged.
- **Processor only** is the processor's own estimate. It leaves out the screen, disks and everything else. Linux lets only root read it, so the service file opens that one file to the bot.
- For the real number while plugged in, you need a smart plug.

## Install on a server

You need a Linux server with systemd, such as Ubuntu. The script installs Docker if it's missing and builds the bot inside it, so the server doesn't need Rust.

1. Copy `config.example.toml` to `servers/your-server.toml` and list your disks there. `servers/homelab.toml` is mine.
2. Save the bot token and your Telegram user ID in one of these two places:
   - **[Doppler](https://www.doppler.com):** sign in on the server with `doppler login`. In the `prd` config of any project, set `TELOXIDE_TOKEN` and `HOMELAB_ASSISTANT_ALLOWED_USERS`. Separate several IDs with commas.
   - **A file on the server:** run `sudo mkdir -p /etc/homelab-assistant`, then `sudoedit /etc/homelab-assistant/token.env`, and add both as `NAME=value` lines. Then run `sudo chmod 600 /etc/homelab-assistant/token.env`.
3. On the server, in this folder, run:

   ```sh
   DOPPLER_PROJECT=your-project ./deploy/install.sh servers/your-server.toml
   ```

   Leave out `DOPPLER_PROJECT` if you use the file. With no options at all, `./deploy/install.sh` installs my server's settings.

To update, run `git pull` and then the same command. Do that after changing a secret in Doppler too, because the bot uses a copy saved on the server. That way it can start while the internet is down.

To follow the log, run `journalctl -u homelab-assistant -f`.

The bot runs as its own user with no special rights, and starts again by itself if it stops or the internet is down.

### How `/apps` sees Docker

Anyone who can control Docker can take over the server, so the bot can't use Docker itself. Instead, it opens a socket that only its user can use. systemd answers by running one fixed command, `docker ps`, and sends back the output. The bot can't change that command.

Without that socket, such as when you try the bot by hand, it runs `docker ps` itself.

## Where things are

| File | What it does |
|---|---|
| `src/main.rs` | Starts the bot, checks who is asking, answers commands |
| `src/apps.rs` | Lists the Docker containers for `/apps` |
| `src/config.rs` | Reads the settings file |
| `src/status.rs` | Reads the numbers for `/status` and writes the message |
| `src/power.rs` | Reads the battery, charger and power use |
| `deploy/` | The install script and the systemd files |
| `servers/` | Settings for real servers |

To add a command, add it to the `Command` enum in `main.rs`. The compiler then points to the `match` in `answer_command` that needs a reply for it.

Before committing, run `cargo fmt`, `cargo clippy --all-targets` and `cargo test`.
