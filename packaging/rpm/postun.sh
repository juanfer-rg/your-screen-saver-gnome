# %postun for the YourScreenSaver .rpm. $1 is the number of versions left:
# 0 means the package was removed, 1 or more means it was upgraded.
if [ "$1" -eq 0 ]; then
    rm -f /etc/systemd/user/graphical-session.target.wants/yourscreensaver.service
    # cargo-generate-rpm does not own directories: drop the ones only we used.
    rmdir /usr/share/gnome-shell/extensions/yourscreensaver-helper@juanfer-rg.github.io \
        /usr/share/doc/your-screen-saver /usr/share/licenses/your-screen-saver 2>/dev/null || :
fi
glib-compile-schemas /usr/share/glib-2.0/schemas >/dev/null 2>&1 || :
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor >/dev/null 2>&1 || :
fi
