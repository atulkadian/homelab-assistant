# homelab-assistant

A small Telegram bot that tells you how your Linux server is doing and lets you fix the usual problems from your phone. It is written in Rust, runs as a systemd service, and needs no open ports or public address.

```
🖥 my-server
⚠️ Storage 2 is almost full

System
Linux (Ubuntu 26.04)
Up for 3d 4h
Processor: 12%, load 0.4 on 8 threads
Hottest part: 52°C (cpu)

Storage 2
▰▰▰▰▰▰▰▰▰▱ 93%
186.0 of 200.0 GiB used
```

## Commands

| Command | What it shows |
|---|---|
| `/status` | Problems first, then processor, memory, disks, temperature, battery, charger and power use |
| `/apps` | Docker containers: failing ones first, then running and stopped |
| `/logs web` | The latest log lines of the app `web`. Without a name, it lists the apps |
| `/backups` | When each backup was last made, and recent problems |
| `/network` | Wi-Fi signal, response times, data used and Tailscale |
| `/manage` | Buttons to restart, stop or start an app |
| `/server` | Buttons to reconnect Wi-Fi, reload its driver, or restart the server |
| `/shutdown my-server` | Shuts the server down after a 30 second countdown, which you can cancel |
| `/help` | The list of commands |

`/manage`, `/server` and `/shutdown` are off until you set `allow_actions = true`. Without it, the bot only reads. With it, each action asks for confirmation first. Shutting down has no button: you type the server's name, so it can't happen by accident.

The bot also sends you a message each time the server starts, so you know that it's back after a restart or a power cut.

## Install

You need a Linux server with systemd, such as Ubuntu or Debian, plus `git` and `curl`. The install script adds Docker if it's missing and builds the bot inside it, so you don't need Rust.

1. **Create a bot.** Message [@BotFather](https://t.me/BotFather) on Telegram, send `/newbot`, and keep the token it gives you. Don't reuse a token from another program, because two programs can't share one.

2. **Get the code and make your settings file.**

   ```sh
   git clone https://github.com/atulkadian/homelab-assistant.git
   cd homelab-assistant
   cp config.example.toml config.toml
   ```

3. **Install it.** The script asks for the token the first time.

   ```sh
   ./deploy/install.sh
   ```

4. **Allow yourself.** Send your bot any message. It won't answer yet, but its log shows your `user_id`:

   ```sh
   sudo journalctl -u homelab-assistant | grep user_id
   ```

   Put that number in `allowed_users` in `config.toml`, add your disks, and run `./deploy/install.sh` again. Now `/status` answers.

**To update,** run `git pull && ./deploy/install.sh`. Run the script after changing `config.toml` too.

**To remove it,** run `sudo systemctl disable --now homelab-assistant homelab-assistant-apps.socket homelab-assistant-actions.socket`, then delete `/etc/homelab-assistant`.

## Settings

Settings live in `config.toml`, which Git ignores. [`config.example.toml`](config.example.toml) explains each one, and [`servers/homelab.toml`](servers/homelab.toml) is an example from a real server.

| Setting | What it does |
|---|---|
| `allowed_users` | Telegram user IDs that may use the bot. Everyone else is ignored |
| `allow_actions` | Set it to `true` to allow `/manage`, `/server`, `/shutdown` and the button to back up now |
| `shutdown_note` | What happens after a shutdown, shown before you do it. Useful if the server wakes by itself |
| `[[disks]]` | One block for each disk in `/status`, with a `name` and the `path` where it's mounted |
| `[backups]` | Which app makes your backups, and how to recognise them in its log. Leave it out if you don't need `/backups`. With `runs_on_start = true`, it gets a button to back up now |

The bot token is kept apart from the settings, in `/etc/homelab-assistant/token.env`. Only root can read that file. To change the token, delete the file and run the script again.

## Use Doppler for the token (optional)

If you keep your secrets in [Doppler](https://www.doppler.com), the install script can take the token from there instead of asking for it.

1. Install the [Doppler CLI](https://docs.doppler.com/docs/install-cli) on the server and run `doppler login`.
2. In the `prd` config of a Doppler project, set:
   - `TELOXIDE_TOKEN`: the bot token.
   - `HOMELAB_ASSISTANT_ALLOWED_USERS`: your Telegram user ID, or several separated by commas. This is optional, and adds to `allowed_users`.
3. Name the project when you install:

   ```sh
   DOPPLER_PROJECT=your-project ./deploy/install.sh
   ```

For a config other than `prd`, set `DOPPLER_CONFIG` too.

The script saves a copy on the server, so the bot can start without internet. After changing a secret in Doppler, run the script again.

## Security

- **Who can use it:** only the user IDs you list, and only in a private chat. Strangers get no reply.
- **Its own user:** the bot runs as a separate user with no special rights, and can't write to the system.
- **Docker access:** anyone who controls Docker can take over the server, so the bot can't use Docker itself. Instead, systemd runs [a short script](deploy/apps-helper.sh) that can only list apps and read their logs. Only the bot can ask it.
- **Actions:** these go through [a second script](deploy/actions-helper.sh), which runs as root but accepts only the actions it lists. The install script turns it on only if you set `allow_actions = true`. Anyone who can open your Telegram can then use it, so lock your phone and turn on two-step verification in Telegram.
- **Old messages:** a confirm button works once, for two minutes, and never after the server has restarted. The same goes for `/shutdown`. So a delayed message can't restart the server or shut it down again.
- **Secrets in logs:** `/logs` hides passwords, tokens and long keys, but it can't recognise every secret. Bot chats aren't end-to-end encrypted, so don't use `/logs` for apps that log sensitive data.

## About the power numbers

- **Whole machine** comes from the battery, so it only shows while a laptop is unplugged.
- **Processor only** is the processor's own estimate. It leaves out the screen, disks and everything else.
- For the real number while plugged in, you need a smart plug.

## Work on the code

You need Rust 1.95 or newer. This works on a Mac too, but the battery, power and Wi-Fi details only show on Linux.

```sh
cp config.example.toml config.toml
read -rs TELOXIDE_TOKEN && export TELOXIDE_TOKEN   # paste the token and press Enter
HOMELAB_ASSISTANT_CONFIG=config.toml cargo run
```

Use a second bot for this if the first is running on a server.

| File | What it does |
|---|---|
| `src/main.rs` | Starts the bot, checks who is asking, answers commands |
| `src/config.rs` | Reads the settings file |
| `src/status.rs`, `src/power.rs` | `/status` |
| `src/apps.rs`, `src/docker.rs` | `/apps`, and asking Docker |
| `src/logs.rs`, `src/redact.rs` | `/logs`, and hiding secrets |
| `src/backups.rs` | `/backups` |
| `src/network.rs` | `/network` |
| `src/actions.rs` | `/manage`, `/server` and their buttons |
| `src/shutdown.rs` | `/shutdown` and its countdown |
| `src/helper.rs` | Talks to the scripts that run as root |
| `src/reply.rs` | Sends messages, and tries again when Telegram can't be reached |
| `src/startup.rs` | The message when the server starts |
| `deploy/` | The install script and the systemd files |
| `servers/` | Settings of real servers |

To add a command, add it to the `Command` enum in `src/main.rs`. The compiler then points to the `match` in `answer_command` that needs a reply for it.

Before committing, run `cargo fmt`, `cargo clippy --all-targets` and `cargo test`.

## License

[MIT](LICENSE)
