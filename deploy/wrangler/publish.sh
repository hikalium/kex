#!/usr/bin/env bash
# Publishes the kex data directory as the production deployment of a
# Cloudflare Pages project.
#
#   publish.sh <data dir>
#   publish.sh --check     only ask Cloudflare for the project, to find a
#                          wrong token or account before the long build
#
# A Pages deployment is the whole site: files that are not in the directory
# are gone from the site afterwards. So the directory has to hold every file
# of ingest/files, and a site that already exists is only replaced by a
# directory that was restored from it (DATA_URL) or on request (REPLACE_SITE).
#
# Environment: CLOUDFLARE_API_TOKEN, CLOUDFLARE_ACCOUNT_ID, PAGES_PROJECT,
# KEX_INGEST (the kex-ingest program), and optionally DATA_URL, REPLACE_SITE
# and GITHUB_STEP_SUMMARY.
set -euo pipefail

# wrangler runs in the directory of this script.
if [ "${1:?the data directory or --check}" = --check ]; then
  data=--check
else
  data=$(cd -- "$1" && pwd)
fi
data_url=${DATA_URL:-}
: "${CLOUDFLARE_API_TOKEN:?the repository secret CLOUDFLARE_API_TOKEN is not set}"
: "${CLOUDFLARE_ACCOUNT_ID:?the repository secret CLOUDFLARE_ACCOUNT_ID is not set}"
: "${PAGES_PROJECT:?}"
[ "$data" = --check ] || : "${KEX_INGEST:?}"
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
# Prints one field of the project, or nothing when it is null.
field() {
  node -e 'const r = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).result || {};
           const v = r[process.argv[2]]; if (v) console.log(typeof v === "string" ? v : "yes");' \
    "$tmp/project.json" "$1"
}
# Tells whether the host of a URL is one of the project's domains.
domain() {
  node -e 'const r = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).result || {};
           process.exit((r.domains || []).includes(new URL(process.argv[2]).host) ? 0 : 1);' \
    "$tmp/project.json" "$1"
}

status=$(project)
if [ "$data" = --check ]; then
  case "$status" in
    200) echo "The Pages project $PAGES_PROJECT exists at $(field subdomain)" ;;
    404) echo "The Pages project $PAGES_PROJECT does not exist yet and will be created" ;;
    *)
      echo "Cloudflare answered $status for the project $PAGES_PROJECT:" >&2
      node -e 'const r = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
               for (const e of r.errors || []) console.error(`${e.code}: ${e.message}`);' "$tmp/project.json" || true
      echo "The token needs the permission Account, Cloudflare Pages, Edit for this account." >&2
      exit 1
      ;;
  esac
  exit 0
fi
if [ "$status" = 404 ]; then
  echo "Creating the Pages project $PAGES_PROJECT"
  wrangler pages project create "$PAGES_PROJECT" --production-branch main
  status=$(project)
fi
if [ "$status" != 200 ]; then
  echo "Cloudflare answered $status for the project $PAGES_PROJECT" >&2
  exit 1
fi
if [ -z "$data_url" ] && [ "${REPLACE_SITE:-}" != true ] && [ -n "$(field latest_deployment)" ]; then
  echo "The project $PAGES_PROJECT already has a deployment, and this run did not start from it." >&2
  echo "Set the repository variable KEX_DATA_URL to the site, or run with replace_site to discard it." >&2
  exit 1
fi

# Every published file has to be here, with the bytes the list names.
"$KEX_INGEST" verify --out "$data" --all

wrangler pages deploy "$data" --project-name "$PAGES_PROJECT" --branch main --commit-dirty=true

# The name can be taken on pages.dev; the project then gets another host.
host=$(field subdomain)
url="https://$host/"
# DATA_URL can name a custom domain of the project instead (docs/ingest.md).
# The next run restores from it, so it has to serve this deployment too.
urls=("$url")
if [ -n "$data_url" ] && [ "${data_url%/}/" != "$url" ] && domain "$data_url"; then
  urls+=("${data_url%/}/")
fi
served() {
  local site
  for site in "${urls[@]}"; do
    curl --fail --silent --show-error -o "$tmp/files" "${site}ingest/files" &&
      cmp -s "$tmp/files" "$data/ingest/files" || return 1
  done
}
for attempt in $(seq 1 20); do
  if served; then
    echo "Published ${urls[*]}"
    if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
      {
        echo
        echo "Published to ${urls[*]}"
        if [ "${#urls[@]}" = 1 ] && [ "${data_url%/}/" != "$url" ]; then
          echo "Set the repository variable \`KEX_DATA_URL\` to \`$url\` so that the next run starts from this site."
        fi
      } >> "$GITHUB_STEP_SUMMARY"
    fi
    exit 0
  fi
  sleep 15
done
echo "${urls[*]} do not all serve the new ingest/files yet" >&2
exit 1
