#!/usr/bin/env bash
# Writes a site that sends its visitors to the page at another address.
#
#   moved.sh <page URL> <directory>
#
# GitHub Pages publishes it at the former address once the page is served
# from somewhere else (docs/ingest.md). A link to a line of source is all in
# the part after #, which no server sees, so the redirect is done by a
# script, and 404.html does the same for any other path.
set -euo pipefail

url=${1:?the page URL, such as https://kex.hikalium.dev/}
dir=${2:?the directory to write}
if ! printf '%s' "$url" | grep -Eqx 'https://[A-Za-z0-9.-]+/'; then
  echo "The page URL must be https://<host>/" >&2
  exit 1
fi
mkdir -p "$dir"
cat > "$dir/index.html" <<HTML
<!doctype html>
<html lang="en">
<meta charset="utf-8">
<title>kex · Kernel source explorer</title>
<link rel="canonical" href="$url">
<script>location.replace("$url" + location.hash);</script>
<p>kex has moved to <a href="$url">$url</a>.</p>
HTML
cp "$dir/index.html" "$dir/404.html"
