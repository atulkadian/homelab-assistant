#!/bin/bash
# Carries out the bot's actions. systemd starts it for each one, as root, so it
# accepts only what is listed here. It prints "ok" at the end if all went well,
# and otherwise says what went wrong.
set -u
read -r action name

wifi_name() {
  local folder
  for folder in /sys/class/net/*/wireless; do
    [[ -e $folder ]] && basename "$(dirname "$folder")" && return
  done
  return 1
}

connect_wifi() {
  local wifi router
  wifi=$(wifi_name) || { echo "This machine has no Wi-Fi."; return 1; }
  if systemctl is-active --quiet NetworkManager; then
    nmcli device connect "$wifi" >/dev/null
  else
    # Not try-restart: after a driver reload this service is stopped.
    systemctl restart "netplan-wpa-$wifi.service"
    networkctl reconfigure "$wifi"
  fi
  # Up to a minute until the router answers.
  for _ in {1..20}; do
    sleep 2
    router=$(ip -4 route show default | awk '{print $3; exit}')
    [[ -n $router ]] && ping -c 1 -W 1 "$router" >/dev/null 2>&1 && return
  done
  echo "Wi-Fi was reset, but the router doesn't answer yet."
  return 1
}

reload_wifi_driver() {
  local wifi driver
  wifi=$(wifi_name) || { echo "This machine has no Wi-Fi."; return 1; }
  driver=$(basename "$(readlink -f "/sys/class/net/$wifi/device/driver/module")")
  [[ -n $driver ]] || { echo "Could not find the Wi-Fi driver."; return 1; }
  # Some drivers have helper modules, which must go first.
  modprobe -r --remove-holders "$driver"
  sleep 2
  modprobe "$driver" || return 1
  for _ in {1..20}; do
    wifi_name >/dev/null && break
    sleep 1
  done
  connect_wifi
}

case $action in
  restart | stop | start)
    if [[ ! $name =~ ^[a-zA-Z0-9][a-zA-Z0-9_.-]*$ ]]; then
      echo "That is not an app name."
      exit 1
    fi
    docker "$action" "$name" >/dev/null && echo ok
    ;;
  reconnect-wifi) connect_wifi && echo ok ;;
  reload-wifi) reload_wifi_driver && echo ok ;;
  # "ok" comes first here, because this script may be stopped before the end.
  reboot) echo ok; systemctl reboot ;;
  shut-down) echo ok; systemctl poweroff ;;
  *) echo "Unknown action." ;;
esac
