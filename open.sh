#!/usr/bin/env bash
# bash open.sh 1 2 3 : opens the issue, the claim and the pull requests of these groups.
# Safe to run again: what already exists is reused, never created twice.
cd "$(dirname "$0")" || exit 1
R=repos/horizon-rust/horizon; ME=fluxxy33; PAUSE=${PAUSE:-8}
die(){ echo "STOP: $*"; exit 1; }
[ $# -gt 0 ] || die "give the group numbers (1 to 11)"
[ "$(gh api user --jq .login)" = $ME ] || die "gh is not signed in as $ME"
for g in "$@"; do
  d=$(printf 'g%02d' "$g"); [ -d "$d" ] || die "no group $g"
  n=$(cat "$d/number" 2>/dev/null)
  [ -n "$n" ] || n=$(gh api "$R/issues?creator=$ME&state=all&per_page=100" --jq "$(cat "$d/find.jq")") || die "can't list the issues"
  [ -n "$n" ] || n=$(gh api "$R/issues" --input "$d/issue.json" --jq .number) || die "issue of group $g: $n"
  case $n in ''|*[!0-9]*) die "bad issue number: $n";; esac
  echo "$n" > "$d/number"; echo "== group $g: https://github.com/horizon-rust/horizon/issues/$n"
  mine(){ gh api "$R/issues/$n" --jq "([.assignees[].login]|index(\"$ME\")!=null) or ($1)"; }
  if [ "$(mine '.state=="closed"')" != true ]; then
    c=$(gh api "$R/issues/$n/comments?per_page=100" --jq "map(select(.user.login==\"$ME\" and (.body|contains(\"/claim\"))))|length") || die "can't read the comments of #$n"
    [ "$c" != 0 ] || gh api "$R/issues/$n/comments" --input claim.json --jq .html_url || die "claim of #$n"
    for i in $(seq 18); do [ "$(mine false)" = true ] && break; sleep "${POLL:-5}"; done
    [ "$(mine false)" = true ] || die "#$n is not assigned to $ME yet: read the bot's answer there, then run again"
  fi
  while read -r k b; do
    [ "$k" = "$g" ] || continue
    url=$(gh api "$R/pulls?head=$ME:fix/$b&state=all" --jq '.[0].html_url // empty') || die "can't look for $b"
    if [ -z "$url" ]; then
      sed "s/@N@/$n/" "$d/$b.json" > "$d/$b.send"
      url=$(gh api "$R/pulls" --input "$d/$b.send" --jq .html_url) || die "pull request $b: $url"
      sleep "$PAUSE"
    fi
    echo "$url $b"; grep -qs " $b\$" done.txt || echo "$url $b" >> done.txt
  done < list.txt
done
echo "$(wc -l < done.txt) of $(wc -l < list.txt) pull requests open"
