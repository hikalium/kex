#!/usr/bin/env bash
# Publishes the page (target/pages) as the production deployment of a
# Cloudflare Pages project, and prints the host that serves it.
#
#   publish-page.sh <page dir>
#
# The project is created when it does not exist. A deployment is the whole
# site, and the page directory is always built whole, so nothing is restored
# first (compare publish.sh, which publishes the data).
#
# Environment: CLOUDFLARE_API_TOKEN, CLOUDFLARE_ACCOUNT_ID, PAGES_PROJECT, and
# optionally GITHUB_STEP_SUMMARY and GITHUB_OUTPUT (gets `url=`).
set -euo pipefail

page=$(cd -- "${1:?the page directory}" && pwd)
: "${CLOUDFLARE_API_TOKEN:?the repository secret CLOUDFLARE_API_TOKEN is not set}"
: "${CLOUDFLARE_ACCOUNT_ID:?the repository secret CLOUDFLARE_ACCOUNT_ID is not set}"
: "${PAGES_PROJECT:?}"
test -f "$page/index.html"
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
api="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID/pages/projects/$PAGES_PROJECT"
wrangler() { (cd "$here" && npx --no-install wrangler "$@"); }
# Reads the project into $tmp/project.json and prints the HTTP status. The
# token goes to curl through a pipe, not through its command line.
project() {
  curl --silent --show-error -o "$tmp/project.json" -w '%{http_code}' \
    -H @<(printf 'Authorization: Bearer %s\n' "$CLOUDFLARE_API_TOKEN") "$api"
}

# Without a 404.html, Pages takes the site for a single-page application and
# answers every unknown path with index.html and 200. The page asks for
# indexes that some releases do not have and reads the 404 (web/app.js).
if [ ! -e "$page/404.html" ]; then
  printf '%s\n' '<!doctype html>' '<meta charset="utf-8">' '<title>Not found · kex</title>' \
    '<p>Not found. <a href="/">kex</a></p>' > "$page/404.html"
fi

status=$(project)
if [ "$status" = 404 ]; then
  echo "Creating the Pages project $PAGES_PROJECT"
  wrangler pages project create "$PAGES_PROJECT" --production-branch main
  status=$(project)
fi
if [ "$status" != 200 ]; then
  echo "Cloudflare answered $status for the project $PAGES_PROJECT" >&2
  echo "The token needs the permission Account, Cloudflare Pages, Edit for this account." >&2
  exit 1
fi

wrangler pages deploy "$page" --project-name "$PAGES_PROJECT" --branch main --commit-dirty=true

# The name can be taken on pages.dev; the project then gets another host.
host=$(node -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).result.subdomain)' \
  "$tmp/project.json")
url="https://$host/"
for attempt in $(seq 1 20); do
  # Not index.html: Cloudflare adds its Web Analytics script to HTML.
  if curl --fail --silent --show-error -o "$tmp/app.js" "${url}app.js" &&
    cmp -s "$tmp/app.js" "$page/app.js"; then
    echo "Published $url"
    [ -z "${GITHUB_OUTPUT:-}" ] || echo "url=$url" >> "$GITHUB_OUTPUT"
    [ -z "${GITHUB_STEP_SUMMARY:-}" ] || printf '\nPublished the page to %s\n' "$url" >> "$GITHUB_STEP_SUMMARY"
    exit 0
  fi
  sleep 15
done
echo "$url does not serve the new app.js yet" >&2
exit 1
