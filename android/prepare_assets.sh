#!/usr/bin/env bash
# Stages clean OpenAmika UI/template assets, mipmap icons, and arm64-v8a Rust
# binaries into android/app/src/main/ before running Gradle.
#
# Never bundles brain/.env, settings.json, memory_f/, logs/, or dirty local
# config/*.json files — only tracked HEAD defaults are copied.
set -euo pipefail

script_dir=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd -P)
repo_root=$(CDPATH= cd -- "$script_dir/.." && pwd -P)
app_main="$script_dir/app/src/main"
assets_dir="$app_main/assets/openamika"
jni_dir="$app_main/jniLibs/arm64-v8a"
tarball="${1:-}"

dev_ui=0
bundle_avatar=1
arg1=""
for arg in "$@"; do
  case "$arg" in
    --dev-ui) dev_ui=1 ;;
    --no-avatar) bundle_avatar=0 ;;
    *) arg1="$arg" ;;
  esac
done

if [[ "$arg1" == "--assets-only" ]]; then
  echo "[1/3] Keeping existing arm64-v8a Rust binaries in $jni_dir..."
  if [[ ! -f "$jni_dir/libopenamika.so" || ! -f "$jni_dir/libopenamika-scripts.so" ]]; then
    echo "Missing staged jniLibs; pass the tarball path instead." >&2
    exit 1
  fi
else
  tarball="$arg1"
  if [[ -z "$tarball" ]]; then
    echo "Usage: $0 [--dev-ui] <path-to-openamika-android-aarch64.tar.gz | --assets-only>" >&2
    exit 1
  fi
  if [[ ! -f "$tarball" ]]; then
    echo "Missing tarball: $tarball" >&2
    exit 1
  fi
  echo "[1/3] Staging arm64-v8a Rust binaries into $jni_dir..."
  rm -rf "$jni_dir"
  mkdir -p "$jni_dir"
  tmpdir=$(mktemp -d)
  trap 'rm -rf "$tmpdir"' EXIT
  tar -xzf "$tarball" -C "$tmpdir"
  cp "$tmpdir/openamika" "$jni_dir/libopenamika.so"
  cp "$tmpdir/openamika-scripts" "$jni_dir/libopenamika-scripts.so"
  chmod 755 "$jni_dir/libopenamika.so" "$jni_dir/libopenamika-scripts.so"
fi

echo "[2/3] Staging clean HEAD runtime assets into $assets_dir..."
rm -rf "$assets_dir"
mkdir -p "$assets_dir"
manifest="$assets_dir/asset_manifest.txt"
: > "$manifest"

# Export strictly clean tracked template/UI/prompt files from HEAD (no local secrets/state).
# With `--dev-ui`, copy `ui/` from the working tree for rapid UI preview before committing.
# Map dotfiles (like `.env.example`) to non-dot asset names because Android aapt2 skips dotfiles.
git -C "$repo_root" ls-files -z \
  ui/ \
  brain/ \
  config/ \
  speech/ \
  settings.example.json \
  .env.example \
  avatar/models/README.md \
  scripts/MekaHime_Amika.manifest.json \
  scripts/default_models.manifest.json \
  scripts/OpenAmika_Free_GPU_Voice.ipynb \
| while IFS= read -r -d '' rel; do
    asset_rel="$rel"
    if [[ "$rel" == .* ]]; then
      asset_rel="_dot_${rel#.}"
    elif [[ "$rel" == */.* ]]; then
      asset_rel=$(printf '%s' "$rel" | sed 's|/\.\([^/]*\)|/_dot_\1|g')
    fi
    dst="$assets_dir/$asset_rel"
    mkdir -p "$(dirname -- "$dst")"
    if (( dev_ui == 1 )) && [[ "$rel" == ui/* ]]; then
      cp "$repo_root/$rel" "$dst"
    else
      git -C "$repo_root" show "HEAD:$rel" > "$dst"
    fi
    printf '%s|%s\n' "$asset_rel" "$rel" >> "$manifest"
  done

# Pre-bundle local Amika & Host Live2D avatars inside the APK (kept untracked in git) so users
# get her immediately on first launch with zero download wait. Pass --no-avatar to omit.
if (( bundle_avatar == 1 )); then
  avatar_count=0
  for model_dir in Amika Host; do
    src_dir="$repo_root/avatar/models/$model_dir"
    if [[ -d "$src_dir" ]]; then
      while IFS= read -r -d '' abs; do
        rel="${abs#"$repo_root"/}"
        dst="$assets_dir/$rel"
        mkdir -p "$(dirname -- "$dst")"
        cp "$abs" "$dst"
        printf '%s|%s\n' "$rel" "$rel" >> "$manifest"
        avatar_count=$((avatar_count + 1))
      done < <(find "$src_dir" -type f ! -name ".*" -print0 | sort -z)
    fi
  done
  echo "Pre-bundled $avatar_count Live2D avatar file(s) from avatar/models/ (untracked in git)."
fi

# Safety assertion: ensure zero private/runtime files leaked into APK assets.
for forbidden in "brain/.env" "settings.json" "config/openai_compat.json" "config/ollama.json" "config/tools.json" "config/messengers.json"; do
  if [[ -e "$assets_dir/$forbidden" ]]; then
    echo "ERROR: forbidden private file found in assets: $forbidden" >&2
    exit 1
  fi
done

echo "[3/3] Generating Android launcher mipmaps from ui/assets/amika-avatar.png..."
python3 - "$repo_root/ui/assets/amika-avatar.png" "$app_main/res" <<'PY'
import os, sys
from PIL import Image, ImageDraw

src = Image.open(sys.argv[1]).convert("RGBA")
res_dir = sys.argv[2]
sizes = {
    "mipmap-mdpi": 48,
    "mipmap-hdpi": 72,
    "mipmap-xhdpi": 96,
    "mipmap-xxhdpi": 144,
    "mipmap-xxxhdpi": 192,
}
for folder, px in sizes.items():
    out_dir = os.path.join(res_dir, folder)
    os.makedirs(out_dir, exist_ok=True)
    # Place avatar cleanly on dark OpenAmika rounded-square backdrop
    bg = Image.new("RGBA", (px, px), (14, 10, 18, 255))
    resized = src.resize((px, px), Image.Resampling.LANCZOS)
    bg.alpha_composite(resized)
    bg.save(os.path.join(out_dir, "ic_launcher.png"), "PNG")
print("Generated launcher icons:", ", ".join(sorted(sizes)))
PY

echo "OK: staged $(wc -l < "$manifest") clean asset files + 2 arm64-v8a binaries."
