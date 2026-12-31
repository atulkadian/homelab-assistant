# homelab-assistant

A small Telegram bot, written in Rust, to check on your Linux server and fix the usual problems from your phone. It needs no open ports or public address.

```
🖥 my-server
⚠️ Storage 2 is almost full

System
Linux (Ubuntu 26.04)
Up for 3d 4h
Processor: 12%, load 0.4 on 8 threads

Storage 2
▰▰▰▰▰▰▰▰▰▱ 93%
186.0 of 200.0 GiB used
```

## Commands

| Command | What it does |
|---|---|
| `/status` | Shows problems, processor, memory, disks, temperature and power |
| `/apps` | Lists your Docker containers |
| `/logs web` | Shows the latest log lines of the app `web` |
| `/backups` | Shows when each backup was last made |
| `/network` | Shows Wi-Fi signal, response times and data used |
| `/manage` | Restarts, stops or starts an app |
| `/server` | Reconnects Wi-Fi, reloads its driver, or restarts the server |
| `/shutdown my-server` | Shuts down the server named `my-server` after 30 seconds, unless you cancel |

The last three are off until you turn them on in the settings. After an outage, the bot tells you how long it lasted and whether the cause was the power, the router, the internet or heat. It alerts you when the server gets too hot and, on a laptop, when the charger loses power. If the bot crashes, it starts again and sends you the reason.

## Install

You need a Linux server with systemd, `git` and `curl`. The script installs Docker if it's missing and builds the bot inside it.

1. Message [@BotFather](https://t.me/BotFather) on Telegram, send `/newbot`, and copy the token.
2. On the server, run this and paste the token when it asks:

   ```sh
   git clone https://github.com/atulkadian/homelab-assistant.git
   cd homelab-assistant
   cp config.example.toml config.toml
   ./deploy/install.sh
   ```

3. Send your bot any message, then find your `user_id` in its log:

   ```sh
   sudo journalctl -u homelab-assistant | grep user_id
   ```

4. Put that number in `allowed_users` in `config.toml`, add your disks, and run `./deploy/install.sh` again.

[`config.example.toml`](config.example.toml) explains every setting. Run the script again after each change. To change the token, delete `/etc/homelab-assistant/token.env` first.

**Update:** `git pull && ./deploy/install.sh`

**Remove:** `sudo systemctl disable --now homelab-assistant homelab-assistant-apps.socket homelab-assistant-actions.socket`, then delete `/etc/homelab-assistant` and `/var/lib/homelab-assistant`.

## Doppler (optional)

The script can take the token from [Doppler](https://www.doppler.com) instead of asking for it. Set `TELOXIDE_TOKEN` in the `prd` config of a project, sign in to the Doppler CLI on the server, and run:

```sh
DOPPLER_PROJECT=your-project ./deploy/install.sh
```

You can also set `HOMELAB_ASSISTANT_ALLOWED_USERS` there, with user IDs separated by commas. For a config other than `prd`, set `DOPPLER_CONFIG`.

## Security

- Only the users you list can use the bot, and only in a private chat.
- The bot has no special rights. Two short scripts, [one that reads](deploy/apps-helper.sh) and [one that acts](deploy/actions-helper.sh), run as root and accept only what they list.
- Anyone who can open your Telegram can use the bot, so turn on two-step verification there.
- `/logs` hides passwords and tokens but can miss some, so avoid it for apps that log sensitive data.

## Development

You need Rust 1.95 or newer, and a second bot if the first is running on a server.

```sh
cp config.example.toml config.toml
read -rs TELOXIDE_TOKEN && export TELOXIDE_TOKEN   # paste the token and press Enter
HOMELAB_ASSISTANT_CONFIG=config.toml cargo run
```

Before committing, run `cargo fmt`, `cargo clippy --all-targets` and `cargo test`.

## License

[MIT](LICENSE)
