#!/bin/sh
# The reads the web client makes to paint a project's overview tab, each with its size as sent, its size
# under gzip and brotli, and the server's CPU time to answer it.
#   SERVER   the server's address, e.g. http://127.0.0.1:7878
#   KEY      a key the server accepts
#   PROJECT  OWNER/REPO
#   PID      the server's process id, for its CPU time from /proc
#   REPEAT   times each read is made for the CPU figure, 20 by default
# Prints one tab-separated line per read: name, bytes, gzip -6, brotli -q 4, brotli -q 11, server CPU
# ms per read (in clock ticks, so coarse below a few hundred repeats), and the response's
# Content-Encoding and Cache-Control headers.
set -eu
REPEAT=${REPEAT:-20}
TCK=$(getconf CLK_TCK)
P=$(printf %s "$PROJECT" | sed 's|/|%2F|g')
KINDS='%5B%22opened%22%2C%22reopened%22%2C%22closed%22%2C%22dropped%22%2C%22claimed%22%2C%22released%22%2C%22claim_lost%22%2C%22asked%22%2C%22replied%22%2C%22decided%22%2C%22waited%22%2C%22resumed%22%5D'
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

cpu() { awk '{print $14 + $15}' "/proc/$PID/stat"; }
read_one() {
  name=$1 path=$2
  curl -gs -D "$tmp/h" -o "$tmp/b" -H 'Accept-Encoding: identity' -H "Authorization: Bearer $KEY" "$SERVER$path"
  before=$(cpu)
  i=0
  while [ "$i" -lt "$REPEAT" ]; do
    curl -gs -o /dev/null -H "Authorization: Bearer $KEY" "$SERVER$path"
    i=$((i + 1))
  done
  after=$(cpu)
  server=$(awk -v a="$before" -v b="$after" -v t="$TCK" -v n="$REPEAT" 'BEGIN{printf "%.2f", (b - a) * 1000 / t / n}')
  raw=$(wc -c <"$tmp/b")
  gz=$(gzip -6c "$tmp/b" | wc -c)
  br4=$(brotli -c -q 4 "$tmp/b" | wc -c)
  br11=$(brotli -c -q 11 "$tmp/b" | wc -c)
  enc=$(grep -i '^content-encoding:' "$tmp/h" | tr -d '\r' | cut -d' ' -f2- || true)
  cc=$(grep -i '^cache-control:' "$tmp/h" | tr -d '\r' | cut -d' ' -f2- || true)
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$name" "$raw" "$gz" "$br4" "$br11" "$server" "${enc:--}" "${cc:--}"
}

printf 'read\tbytes\tgzip6\tbr4\tbr11\tserver_ms\tencoding\tcache\n'
read_one whoami "/whoami"
read_one projects "/projects?filter=%7B%7D&sort=%5B%22slug%22%2C%22ASC%22%5D&range=%5B0%2C999%5D"
read_one counts "/counts"
read_one graph "/graph?project=$P"
read_one todo "/todo?project=$P"
read_one questions "/questions?project=$P"
read_one facts "/facts?project=$P"
read_one areas "/areas?project=$P"
read_one status "/status?project=$P"
read_one wip "/wip?project=$P"
read_one next "/next?project=$P&n=8"
read_one events "/events?filter=%7B%22project%22%3A%22$P%22%2C%22kind%22%3A$KINDS%7D&sort=%5B%22seq%22%2C%22DESC%22%5D&range=%5B0%2C299%5D"
read_one lead "/lead?project=$P"
read_one machines "/machines"
read_one whole "/metrics?project=$P&scope=project&days=14"
read_one releases "/metrics?project=$P&scope=releases"
read_one summary "/summary?project=$P"
read_one work_next "/next?project=$P&n=200"
read_one show "/show/T10?project=$P"
read_one log "/log/T10?project=$P"
