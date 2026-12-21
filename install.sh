#!/usr/bin/env bash
# Install Yeelight Studio for the current user (no root needed).
#
#   ./install.sh               build and install the app, CLI, icon and menu entry
#   ./install.sh --autostart   the same, plus start the app at login
#   ./install.sh --uninstall   remove everything this script installs
#
# Honours XDG_DATA_HOME, XDG_CONFIG_HOME and XDG_BIN_HOME (defaults:
# ~/.local/share, ~/.config, ~/.local/bin). Safe to run repeatedly.
set -euo pipefail

app_id=yeelight-studio
binaries=(yeelight-studio yeelightctl)

usage() {
    sed -n '2,9s/^# \{0,1\}//p' "$0"
}

autostart=0
uninstall=0
for arg in "$@"; do
    case "$arg" in
        --autostart) autostart=1 ;;
        --uninstall) uninstall=1 ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "install.sh: unknown option '$arg'" >&2
            usage >&2
            exit 2
            ;;
    esac
done
if ((autostart && uninstall)); then
    echo "install.sh: --autostart and --uninstall cannot be combined" >&2
    exit 2
fi

: "${HOME:?HOME is not set}"
source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
bin_dir=${XDG_BIN_HOME:-$HOME/.local/bin}
data_dir=${XDG_DATA_HOME:-$HOME/.local/share}
config_dir=${XDG_CONFIG_HOME:-$HOME/.config}
icon_theme_dir=$data_dir/icons/hicolor
icon_file=$icon_theme_dir/scalable/apps/$app_id.svg
applications_dir=$data_dir/applications
desktop_file=$applications_dir/$app_id.desktop
autostart_file=$config_dir/autostart/$app_id.desktop

done_lines=()
note() { done_lines+=("$*"); }

# Copy $1 to $2 (mode $3) via a temporary file, so a running binary or a
# half-written file is never left behind.
put_file() {
    local src=$1 dest=$2 mode=$3 tmp
    mkdir -p -- "$(dirname -- "$dest")"
    tmp=$(mktemp "$dest.XXXXXX")
    cat -- "$src" >"$tmp"
    chmod "$mode" "$tmp"
    mv -f -- "$tmp" "$dest"
}

remove_file() {
    if [[ -e $1 || -L $1 ]]; then
        rm -f -- "$1"
        note "removed $1"
    else
        note "not present: $1"
    fi
}

# Refresh desktop caches, but only ones that already exist: creating a
# user-level icon cache would hide icons other apps install later.
refresh_caches() {
    if [[ -f $icon_theme_dir/icon-theme.cache ]] && command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache --force --ignore-theme-index --quiet "$icon_theme_dir" 2>/dev/null || true
    fi
    if [[ -f $applications_dir/mimeinfo.cache ]] && command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database --quiet "$applications_dir" 2>/dev/null || true
    fi
}

# Quote a path for a desktop entry's Exec key: Exec quoting, then the
# string-level backslash escaping applied on top of it.
exec_quote() {
    local s=$1
    s=${s//\\/\\\\\\\\}
    s=${s//\"/\\\\\"}
    s=${s//\`/\\\\\`}
    s=${s//\$/\\\\\$}
    s=${s//%/%%}
    printf '"%s"' "$s"
}

# Render the desktop entry template into $1. Extra lines go at the end of the
# main group, before the first blank line, so they stay out of the actions.
write_desktop_entry() {
    local dest=$1 content exec_line try_exec tmp_dir tmp
    shift
    local head tail
    content=$(<"$source_dir/assets/$app_id.desktop")
    exec_line=$(exec_quote "$bin_dir/yeelight-studio")
    try_exec=${bin_dir//\\/\\\\}
    content=${content//@EXEC@/"$exec_line"}
    content=${content//@TRY_EXEC@/"$try_exec/yeelight-studio"}
    mkdir -p -- "$(dirname -- "$dest")"
    # A temp directory keeps the .desktop name, which the validator wants.
    tmp_dir=$(mktemp -d "$(dirname -- "$dest")/.$app_id.XXXXXX")
    tmp=$tmp_dir/$app_id.desktop
    head=${content%%$'\n\n'*}
    tail=${content#"$head"}
    {
        printf '%s\n' "$head"
        for line in "$@"; do printf '%s\n' "$line"; done
        printf '%s\n' "${tail#$'\n'}"
    } >"$tmp"
    chmod 644 "$tmp"
    if command -v desktop-file-validate >/dev/null 2>&1; then
        desktop-file-validate "$tmp" >&2 || echo "install.sh: warning: $dest did not validate" >&2
    fi
    mv -f -- "$tmp" "$dest"
    rmdir -- "$tmp_dir"
}

do_uninstall() {
    for name in "${binaries[@]}"; do
        remove_file "$bin_dir/$name"
    done
    remove_file "$desktop_file"
    remove_file "$autostart_file"
    remove_file "$icon_file"
    refresh_caches
    note "settings and saved scenes were left in place"
}

do_install() {
    if ! command -v cargo >/dev/null 2>&1; then
        echo "install.sh: cargo not found; install Rust from https://rustup.rs and try again" >&2
        exit 1
    fi

    echo "Building release binaries (this can take a few minutes)..."
    local build_args=(build --release --locked --manifest-path "$source_dir/Cargo.toml")
    for name in "${binaries[@]}"; do build_args+=(--bin "$name"); done
    # Ask cargo where it put the binaries rather than guessing the target dir.
    local artifacts
    artifacts=$(cargo "${build_args[@]}" --message-format=json-render-diagnostics |
        grep -o '"executable":"[^"]*"' | sed 's/^"executable":"//; s/"$//')

    for name in "${binaries[@]}"; do
        local built
        built=$(grep -m1 "/$name\$" <<<"$artifacts" || true)
        if [[ -z $built || ! -x $built ]]; then
            echo "install.sh: cargo did not report a '$name' binary" >&2
            exit 1
        fi
        put_file "$built" "$bin_dir/$name" 755
        note "installed $bin_dir/$name"
    done

    put_file "$source_dir/assets/$app_id.svg" "$icon_file" 644
    note "installed $icon_file"

    write_desktop_entry "$desktop_file"
    note "installed $desktop_file"

    if ((autostart)); then
        write_desktop_entry "$autostart_file" "X-GNOME-Autostart-enabled=true"
        note "installed $autostart_file (starts at login)"
    elif [[ -e $autostart_file ]]; then
        write_desktop_entry "$autostart_file" "X-GNOME-Autostart-enabled=true"
        note "updated $autostart_file (installed earlier; --uninstall removes it)"
    fi

    refresh_caches
}

if ((uninstall)); then
    do_uninstall
    echo "Yeelight Studio uninstalled:"
else
    do_install
    echo "Yeelight Studio installed:"
fi
for line in "${done_lines[@]}"; do
    echo "  $line"
done

if ((!uninstall)); then
    case ":${PATH:-}:" in
        *":$bin_dir:"*) echo "$bin_dir is on your PATH: run 'yeelight-studio' or 'yeelightctl'." ;;
        *)
            echo "$bin_dir is NOT on your PATH. The menu entry works anyway; for the"
            echo "terminal, add this to your shell profile and open a new terminal:"
            # shellcheck disable=SC2016 # $PATH is meant literally here
            printf '  export PATH="%s:$PATH"\n' "${bin_dir/#"$HOME"/\$HOME}"
            ;;
    esac
fi
