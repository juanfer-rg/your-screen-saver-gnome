# %post for the YourScreenSaver .rpm (runs on install and upgrade; idempotent).
glib-compile-schemas /usr/share/glib-2.0/schemas >/dev/null 2>&1 || :
touch --no-create /usr/share/icons/hicolor >/dev/null 2>&1 || :
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor >/dev/null 2>&1 || :
fi
# Start the idle daemon in every user's graphical session from the next login on.
systemctl --global enable yourscreensaver.service >/dev/null 2>&1 || :
