#!/usr/bin/env bash
set -euo pipefail

# Silence MangoHud implicit Vulkan layer on headless renders.
export DISABLE_MANGOHUD="${DISABLE_MANGOHUD:-1}"

# Auto-locate ffmpeg + ffprobe in /nix/store when missing from PATH.
if ! command -v ffmpeg >/dev/null 2>&1 || ! command -v ffprobe >/dev/null 2>&1; then
    nix_ffmpeg_bin=""
    for dir in /nix/store/*-ffmpeg-*-bin/bin; do
        if [[ -x "$dir/ffmpeg" && -x "$dir/ffprobe" ]]; then
            # Prefer full ffmpeg over ffmpeg-headless.
            if [[ "$dir" != *headless* ]]; then
                nix_ffmpeg_bin="$dir"
            elif [[ -z "$nix_ffmpeg_bin" ]]; then
                nix_ffmpeg_bin="$dir"
            fi
        fi
    done
    if [[ -n "$nix_ffmpeg_bin" ]]; then
        export PATH="$nix_ffmpeg_bin:$PATH"
    fi
fi

# Auto-locate libvulkan.so.1 and NixOS ICD driver libs if not present in /lib or /usr/lib.
if [[ ! -e /lib/libvulkan.so.1 && ! -e /usr/lib/libvulkan.so.1 ]]; then
    nix_vk_lib=""
    for dir in /nix/store/*-vulkan-loader-*/lib; do
        if [[ "$dir" != *-dev/lib && -e "$dir/libvulkan.so.1" ]]; then
            nix_vk_lib="$dir"
        fi
    done
    extra_ld=""
    if [[ -n "$nix_vk_lib" ]]; then
        extra_ld="$nix_vk_lib"
    fi
    if [[ -d /run/opengl-driver/lib ]]; then
        extra_ld="${extra_ld:+$extra_ld:}/run/opengl-driver/lib"
    fi
    if [[ -n "$extra_ld" ]]; then
        export LD_LIBRARY_PATH="${extra_ld}${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    fi
fi

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/.." && pwd)"

if [[ -n "${MG_RENDER_BIN:-}" ]]; then
    bin="$MG_RENDER_BIN"
elif [[ -x "$repo_root/target/release/mg-render" ]]; then
    bin="$repo_root/target/release/mg-render"
elif [[ -x "$HOME/.local/bin/mg-render" ]]; then
    bin="$HOME/.local/bin/mg-render"
elif command -v mg-render >/dev/null 2>&1; then
    bin="$(command -v mg-render)"
else
    echo "error: mg-render binary not found (set MG_RENDER_BIN or run cargo build --release)" >&2
    exit 1
fi

exec "$bin" "$@"
