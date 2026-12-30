#!/bin/sh
# Answers the bot's questions about Docker. systemd starts it for each question.
# It runs as root, so it accepts only these two and checks the app's name.
read -r question name

case $question in
  list)
    exec docker ps --all --format '{{json .}}'
    ;;
  logs)
    case $name in
      '' | [!a-zA-Z0-9]* | *[!a-zA-Z0-9_.-]*)
        echo "That is not an app name."
        exit 1
        ;;
    esac
    exec docker logs --timestamps --tail 300 "$name"
    ;;
  *)
    echo "Unknown question."
    exit 1
    ;;
esac
