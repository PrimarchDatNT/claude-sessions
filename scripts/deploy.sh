#!/usr/bin/env bash
# deploy.sh [mac] [desktop] [hp] [--dry-run]: this clone's master built and installed on each machine named (default:
# mac desktop), run from the Mac's clone. One call for what was done by hand each time: pull, install-macos.sh, a capped
# build + tests + install.sh over ssh, and the HP's bundle + copied binaries.
#   mac      ./scripts/install-macos.sh in this clone
#   desktop  over ssh ($CS_DESKTOP, default desktop-lan; ~/Desktop/claude-sessions there): git pull --ff-only, cargo build
#            and cargo test under systemd-run caps (3G, low CPU, -j2; that box thrashes on a full-parallel build) in
#            target/deploy (target/release is what the installed links and Claude Code's hook run: it changes only at
#            the install), then the binaries are copied to target/release and ./scripts/install.sh --no-build runs.
#            A failing build or test: nothing installed there, target/release untouched.
#   hp       ($CS_HP, default hp): it can't pull (no GitHub credentials) nor build in a reasonable time, so its source
#            comes from here as a git bundle and its binaries from the desktop's build of the same commit (built first,
#            installed on the desktop only when desktop is named too), copied through this Mac and checked by sha256,
#            then ./scripts/install.sh --no-build there.
# Every machine gets the same commit: this clone's master, clean, and pushed when desktop or hp is named. A running app
# keeps its old binary until its "New build · Restart" (tabs survive): the end says where that is needed.
# Exit 0 every machine done, 1 one failed (the others still done), 2 usage or this clone not ready.
# bash 3.2 compatible (macOS).
# The scripts that run on the desktop and the hp are single-quoted on purpose: they expand there.
# shellcheck disable=SC2016
set -eu
cd "$(dirname "$0")/.."
DESKTOP=${CS_DESKTOP:-desktop-lan}
HP=${CS_HP:-hp}
DIR=Desktop/claude-sessions # under the hosts' homes
SSH="ssh -o BatchMode=yes -o ConnectTimeout=15 -o ServerAliveInterval=30"
mac=0 desktop=0 hp=0 dry=0
for a in "$@"; do
  case $a in
    mac) mac=1 ;;
    desktop) desktop=1 ;;
    hp) hp=1 ;;
    -n | --dry-run) dry=1 ;;
    -h | --help) sed -n '2,/^# bash 3.2/p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "deploy.sh: unknown argument $a (mac, desktop, hp, --dry-run)" >&2; exit 2 ;;
  esac
done
[ $((mac + desktop + hp)) -gt 0 ] || { mac=1; desktop=1; }
die() { echo "deploy.sh: $*" >&2; exit 2; }
ind() { sed 's/^/  /'; }

# ---- the commit every machine gets
[ "$(git rev-parse --abbrev-ref HEAD)" = master ] || die "this clone is not on master"
[ -z "$(git status --porcelain)" ] || die "uncommitted changes here: commit (and push) first, so every machine gets the same commit"
git fetch -q origin || die "git fetch failed"
behind=$(git rev-list --count HEAD..origin/master)
ahead=$(git rev-list --count origin/master..HEAD)
if [ "$ahead" != 0 ] && [ $((desktop + hp)) -gt 0 ]; then
  die "$ahead commit(s) here not pushed: push first (the desktop builds what origin has)"
fi
if [ "$behind" != 0 ]; then
  [ "$ahead" = 0 ] || die "this clone and origin/master have diverged: pull --rebase first"
  echo "pulling $behind commit(s)"
  [ $dry = 1 ] || git pull --ff-only -q
fi
SHA=$(git rev-parse "$([ $dry = 1 ] && [ "$behind" != 0 ] && echo origin/master || echo HEAD)")
echo "deploying $(git log --oneline -1 "$SHA" | cut -c1-100)"
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
failed=0
restart=""

# ---- mac
if [ $mac = 1 ]; then
  echo "== mac"
  if [ $dry = 1 ]; then
    echo "  ./scripts/install-macos.sh"
  elif ./scripts/install-macos.sh >"$T/mac.log" 2>&1; then
    grep -E "Finished|installed:" "$T/mac.log" | ind
    # the app running now started from the old binary (install-macos.sh replaces the file, the process keeps its own)
    app="/Applications/Claude Sessions.app/Contents/MacOS/claude-sessions"
    if pgrep -fx "$app" >/dev/null; then restart="$restart mac"; fi
  else
    tail -n 20 "$T/mac.log" | ind
    echo "  mac: failed"
    failed=1
  fi
fi

# ---- desktop: pull, capped build + tests, install (or only build, for the HP)
# The script goes on bash's stdin (whatever the login shell); args: commit, install yes|no, the clone under ~.
DESKTOP_SCRIPT='
set -u
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
sha=$1 install=$2 dir=$3
cd "$HOME/$dir" || { echo "no clone at ~/$dir"; exit 3; }
out=$(git pull --ff-only -q 2>&1) || { echo "git pull --ff-only failed: $out"; exit 4; }
[ "$(git rev-parse HEAD)" = "$sha" ] || { echo "at $(git rev-parse --short HEAD) after the pull, not ${sha:0:7}: origin moved? deploy again"; exit 5; }
log=$HOME/.cache/cs-deploy
mkdir -p "$log"
capped() {
  if command -v systemd-run >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
    systemd-run --user --collect --wait --pipe -q -p MemoryMax=3G -p MemorySwapMax=1G -p CPUWeight=10 -p Nice=19 \
      --working-directory="$PWD" -E PATH="$PATH" -E HOME="$HOME" "$@"
  else
    nice -n 19 "$@"
  fi
}
t0=$(date +%s)
tdir=$PWD/target/deploy # built and tested apart: target/release (what runs) changes only when installing
if ! capped cargo build --release -j2 --target-dir "$tdir" >"$log/build.log" 2>&1; then
  tail -n 20 "$log/build.log"; echo "build failed (~/.cache/cs-deploy/build.log): nothing installed"; exit 6
fi
if ! capped cargo test --release -j2 --target-dir "$tdir" >"$log/test.log" 2>&1; then
  grep -E "^test result|FAILED|panicked" "$log/test.log" | head -n 20
  echo "tests failed (~/.cache/cs-deploy/test.log): nothing installed"; exit 7
fi
passed=$(grep -E "^test result" "$log/test.log" | awk "{s += \$4} END {print s + 0}")
echo "built + $passed tests passed in $(( $(date +%s) - t0 ))s"
if [ "$install" = yes ]; then
  mkdir -p target/release
  for b in claude-sessions cs; do  # a new file moved over the old one: a running app keeps its own
    cp "$tdir/release/$b" "target/release/$b.new" && mv -f "target/release/$b.new" "target/release/$b" || { echo "copying $b into target/release failed"; exit 8; }
  done
  ./scripts/install.sh --no-build >"$log/install.log" 2>&1 || { tail -n 10 "$log/install.log"; echo "install.sh failed"; exit 8; }
  tail -n 1 "$log/install.log"
  for pid in $(pgrep -x claude-sessions); do  # the app (one word: no ptyd, no hook) on the binary install.sh replaced
    [ "$(ps -o args= -p "$pid" | wc -w)" = 1 ] || continue
    case $(readlink "/proc/$pid/exe") in *"(deleted)") echo "RESTART: the app running since $(ps -o lstart= -p "$pid") has the old build" ;; esac
  done
fi
(cd "$tdir/release" && sha256sum claude-sessions cs) | sed "s/^/SHA256 /"
'
desktop_ok=0
if [ $desktop = 1 ] || [ $hp = 1 ]; then
  inst=$([ $desktop = 1 ] && echo yes || echo no)
  echo "== desktop ($DESKTOP)$([ "$inst" = no ] && echo ": build for the hp only")"
  if [ $dry = 1 ]; then
    echo "  git pull --ff-only; capped cargo build + test; $([ "$inst" = yes ] && echo ./scripts/install.sh || echo "no install")"
    desktop_ok=1
  else
    set +e
    $SSH "$DESKTOP" bash -s -- "$SHA" "$inst" "$DIR" <<<"$DESKTOP_SCRIPT" >"$T/desktop.log" 2>&1
    rc=$?
    set -e
    grep -v '^SHA256 ' "$T/desktop.log" | sed 's/^RESTART: //' | ind
    if [ $rc = 0 ]; then
      desktop_ok=1
      grep -q '^RESTART: ' "$T/desktop.log" && restart="$restart desktop"
    else
      echo "  desktop: failed (exit $rc)"
      failed=1
    fi
  fi
fi

# ---- hp: source as a bundle from here, binaries from the desktop's build
if [ $hp = 1 ]; then
  echo "== hp ($HP)"
  if [ $desktop_ok = 0 ]; then
    echo "  skipped: no desktop build of this commit"
    failed=1
  elif [ $dry = 1 ]; then
    echo "  git bundle (hp's HEAD..master) → fetch + merge --ff-only there; desktop binaries → *.new, sha256 checked, mv;"
    echo "  ./scripts/install.sh --no-build"
  else
    # each command on bash's stdin: the hp's login shell may be fish
    hp_sh() { $SSH "$HP" bash -s -- "$@"; }
    sha_of() { grep "^SHA256 [0-9a-f]* *$1\$" "$T/desktop.log" | awk '{print $2}'; }
    hp_step() {
      hp_head=$(hp_sh "$DIR" <<<'git -C "$HOME/$1" rev-parse HEAD') || return 3
      if [ "$hp_head" != "$SHA" ]; then
        if git merge-base --is-ancestor "$hp_head" "$SHA" 2>/dev/null; then
          git bundle create -q "$T/cs.bundle" "$hp_head..master"
        else
          git bundle create -q "$T/cs.bundle" master
        fi
        scp -q -o BatchMode=yes "$T/cs.bundle" "$HP:$DIR/.git/cs-deploy.bundle" || return 4
        hp_sh "$DIR" <<<'cd "$HOME/$1" && git fetch -q .git/cs-deploy.bundle +master:refs/remotes/origin/master &&
          git merge --ff-only -q refs/remotes/origin/master; rc=$?; rm -f .git/cs-deploy.bundle; exit $rc' || {
          echo "the hp's clone did not take the bundle (local changes in the way?)"
          return 5
        }
        echo "source: $(echo "$hp_head" | cut -c1-7) → $(echo "$SHA" | cut -c1-7)"
      fi
      for b in claude-sessions cs; do
        scp -q -o BatchMode=yes "$DESKTOP:$DIR/target/deploy/release/$b" "$T/$b" || return 6
        [ "$(shasum -a 256 "$T/$b" | awk '{print $1}')" = "$(sha_of $b)" ] || { echo "$b changed on its way from the desktop"; return 6; }
        scp -q -o BatchMode=yes "$T/$b" "$HP:$DIR/target/release/$b.new" || return 6
      done
      # the copies checked again there, then moved over the old ones (a running app keeps its own) and installed
      hp_sh "$DIR" "$(sha_of claude-sessions)" "$(sha_of cs)" <<<'cd "$HOME/$1" || exit 7
        [ "$(sha256sum target/release/claude-sessions.new | cut -d" " -f1)" = "$2" ] &&
          [ "$(sha256sum target/release/cs.new | cut -d" " -f1)" = "$3" ] || { echo "the binaries changed on their way to the hp"; exit 6; }
        chmod +x target/release/claude-sessions.new target/release/cs.new
        mv -f target/release/claude-sessions.new target/release/claude-sessions
        mv -f target/release/cs.new target/release/cs
        log=$HOME/.cache/cs-deploy
        mkdir -p "$log"
        ./scripts/install.sh --no-build >"$log/install.log" 2>&1 || { tail -n 10 "$log/install.log"; exit 7; }
        tail -n 1 "$log/install.log"
        for pid in $(pgrep -x claude-sessions); do  # the app (one word: no ptyd, no hook) on the replaced binary
          [ "$(ps -o args= -p "$pid" | wc -w)" = 1 ] || continue
          case $(readlink "/proc/$pid/exe") in *"(deleted)") echo "RESTART: the app running since $(ps -o lstart= -p "$pid") has the old build" ;; esac
        done' || return 7
      return 0
    }
    set +e
    hp_step >"$T/hp.log" 2>&1
    rc=$?
    set -e
    sed 's/^RESTART: //' "$T/hp.log" | ind
    if [ $rc = 0 ]; then
      grep -q '^RESTART: ' "$T/hp.log" && restart="$restart hp"
    else
      echo "  hp: failed (exit $rc)"
      failed=1
    fi
  fi
fi

[ -z "$restart" ] || echo "running on the old build:$restart: click \"New build · Restart\" in the app's status bar there"
exit $failed
