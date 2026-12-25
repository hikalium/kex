#!/usr/bin/env bash
# Checks that a page host and a data host serve kex the way the browser
# needs, for example after a change of domain (docs/ingest.md).
#
#   check-hosts.sh <page URL> <data URL> [<former page URL>]
#   check-hosts.sh https://kex.hikalium.dev/ https://kex-data.hikalium.dev/ https://hikalium.github.io/kex/
#
# Every URL ends with a slash. The script only reads; it needs curl.
set -euo pipefail

page=${1:?the page URL, such as https://kex.hikalium.dev/}
data=${2:?the data URL, such as https://kex-data.hikalium.dev/}
former=${3:-}
for url in "$page" "$data" $former; do
  case "$url" in
    http://*/ | https://*/) ;;
    *) echo "$url has to start with https:// and end with a slash" >&2; exit 2 ;;
  esac
done
origin=$(printf '%s' "$page" | sed -E 's#^(https?://[^/]+)/.*#\1#')
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
failed=0
# A line starts with ok, note or FAIL; only FAIL makes the script fail.
ok() { echo "ok    $1"; }
bad() { echo "FAIL  $1"; failed=1; }

# get <name> <url> [curl options]: the body goes to $tmp/<name>, the headers
# of the last answer to $tmp/<name>.h in lower case without carriage returns.
get() {
  local name=$1 url=$2
  shift 2
  if ! curl --silent --show-error --max-time 60 --header "Origin: $origin" \
    --output "$tmp/$name" --dump-header "$tmp/$name.raw" "$@" "$url"; then
    : > "$tmp/$name.h"
    return 1
  fi
  tr -d '\r' < "$tmp/$name.raw" | tr '[:upper:]' '[:lower:]' |
    awk '/^http\// { out = "" } { out = out $0 "\n" } END { printf "%s", out }' > "$tmp/$name.h"
}
status() { sed -n '1s#^http/[0-9.]* \([0-9]*\).*#\1#p' "$tmp/$1.h"; }
header() { sed -n "s/^$2: *//p" "$tmp/$1.h" | head -n 1; }

# The data host: another origin reads it with fetch() and with Range.
if get releases "${data}releases" && [ "$(status releases)" = 200 ]; then
  ok "${data}releases is served"
else
  bad "${data}releases answered $(status releases)"
fi
if [ "$(header releases access-control-allow-origin)" = '*' ]; then
  ok "the data host allows other origins"
else
  bad "the data host sends no Access-Control-Allow-Origin: * (deploy/data/_headers)"
fi
# Cloudflare Pages ignores Range and sends the whole chunk, which the page
# cuts itself (web/app.js). That is slower on the first view, not an error.
get chunk "${data}pack/0" --range 0-99 || true
bytes=$(wc -c < "$tmp/chunk" 2>/dev/null || echo 0)
if [ "$(status chunk)" = 206 ] && [ "$bytes" -eq 100 ] &&
  header chunk content-range | grep -q '^bytes 0-99/'; then
  ok "${data}pack/0 honors byte ranges"
elif [ "$(status chunk)" = 200 ] && [ "$bytes" -gt 100 ]; then
  echo "note  ${data}pack/0 ignores Range and sends the whole chunk of $bytes bytes"
else
  bad "${data}pack/0 answered $(status chunk) with $bytes bytes for a range of 100"
fi
if header chunk access-control-expose-headers | grep -q 'content-range'; then
  ok "the page may read Content-Range"
else
  bad "Access-Control-Expose-Headers of ${data}pack/0 does not name Content-Range"
fi
if [ -z "$(header chunk content-encoding)" ]; then
  ok "chunks are not compressed"
else
  bad "${data}pack/0 is sent with Content-Encoding: $(header chunk content-encoding)"
fi
if header chunk cache-control | grep -q 'immutable'; then
  ok "chunks are cached as immutable"
else
  bad "${data}pack/0 has Cache-Control: $(header chunk cache-control)"
fi

# The page host.
if get index "$page" && [ "$(status index)" = 200 ]; then
  ok "$page is served"
else
  bad "$page answered $(status index)"
fi
if grep -q "<html [^>]*data-site=\"$data\"" "$tmp/index" 2>/dev/null; then
  ok "the page reads its data from $data"
else
  site=$(sed -n 's/.*<html [^>]*data-site="\([^"]*\)".*/\1/p' "$tmp/index" 2>/dev/null | head -n 1)
  bad "the page reads its data from ${site:-the data/ beside it}; set KEX_PAGE_DATA_URL to $data and run Publish kex"
fi
get wasm "${page}kex.wasm" || true
if [ "$(status wasm)" = 200 ] && [ "$(header wasm content-type)" = application/wasm ]; then
  ok "${page}kex.wasm is application/wasm"
else
  bad "${page}kex.wasm answered $(status wasm) as $(header wasm content-type)"
fi
case "$page" in
  https://*)
    get plain "http://${page#https://}" || true
    case "$(status plain):$(header plain location)" in
      30[1278]:"$page"*) ok "http:// redirects to $page" ;;
      *) bad "http://${page#https://} answered $(status plain); turn on Enforce HTTPS" ;;
    esac
    ;;
esac

# Links to the former address have to arrive at the page. The fragment after
# # never reaches a server; the browser carries it over a redirect.
if [ -n "$former" ]; then
  get former "$former" || true
  case "$(status former):$(header former location)" in
    30[1278]:"$page"*) ok "$former redirects to $page" ;;
    200:*)
      # deploy/moved.sh: a page whose script goes to the new address.
      if grep -qF "location.replace(\"$page\" + location.hash)" "$tmp/former"; then
        ok "$former sends its visitors to $page"
      else
        bad "$former is served and does not send its visitors to $page"
      fi
      ;;
    *) bad "$former answered $(status former) and does not redirect to $page" ;;
  esac
fi
exit "$failed"
