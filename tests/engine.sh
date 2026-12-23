#!/bin/sh
# Engine double for fault injection. Real Compose must never run in this test.
set -eu
echo "$*" >>trace
case "$1" in
  compose)
    case "$4" in
      ps) echo container ;;
      up)
        if [ "${5:-}" = -d ] && [ "${6:-}" = --force-recreate ]; then
          [ "$FAULT" != recreate ] || exit 42
          cp new.json active.json
        else
          # Report the new external volumes exactly as the engine would.
          for v in matrix certificates; do
            new=$(awk -v v="$v" '$1=="volume" && $2=="create" && index($3,"matrixctl_" v "_")==1 {print $3}' trace)
            sed -i "s/old_${v}/$new/g" old.json
          done
          cp old.json active.json
        fi ;;
    esac ;;
  inspect) cat active.json ;;
  image)
    case "$3" in
      localhost/*) echo '[{"Id":"old"}]' ;;
      *) echo '[{"Id":"new"}]' ;;
    esac ;;
  pull) [ "$FAULT" != pull ] || exit 42 ;;
  tag|volume) : ;;
  run)
    [ "$FAULT" != archive ] || exit 42
    case "$*" in
      *-xf*) cat >/dev/null ;;
      *) echo data ;;
    esac ;;
  *) exit 99 ;;
esac
