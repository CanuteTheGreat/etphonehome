#!/bin/bash
set -euo pipefail
[[ ${RUNNER_ENVIRONMENT:-} == github-hosted && $RUNNER_OS == macOS ]]
export ICED_BACKEND=tiny-skia
mkdir -p pictures
for width in 800 1280; do
  for theme in light dark; do
    for page in main profiles logs settings about editor filter-empty filter-three filter-broken filter-limit; do
      fixture=empty
      if [[ $page == filter-* ]]; then fixture=${page#filter-}; fi
      export ETPHONEHOME_CONFIG="$PWD/dist/$theme-$fixture.toml"
      output="pictures/$theme-$width-$page.png"
      desktop/target/debug/pictures "$output" "$width" "$page"
      test "$(wc -c < "$output")" -gt 5000
    done
    test "$(shasum pictures/"$theme-$width-"*.png | cut -d' ' -f1 | sort -u | wc -l)" -eq 10
  done
done
