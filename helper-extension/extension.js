// YourScreenSaver Helper: keeps the screensaver windows above everything
// and focused.
//
// On Wayland, Mutter does not let a window opened without user interaction
// (the idle daemon's) take the focus, so the screensaver would open below
// the active window. This extension only watches the windows whose app id is
// the screensaver's and, while they are full screen, makes them "always on
// top", puts them on every workspace and activates them; again if they get
// minimized, lose "above" or another window takes the focus. The
// preferences window has the same app id but is never full screen, so it is
// left alone. Nothing else.

import GLib from 'gi://GLib';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const APP_ID = 'io.github.juanfer_rg.YourScreenSaver';

export default class YourScreenSaverHelper extends Extension {
    enable() {
        this._windows = new Map(); // MetaWindow → its signal ids
        this._pending = new Set(); // windows to raise on the next idle
        this._idleId = 0;
        this._displayIds = [
            global.display.connect('window-created', (_display, win) => this._track(win)),
            global.display.connect('notify::focus-window', () => this._onFocusChanged()),
        ];
        // On Wayland the app id is usually not known yet at 'window-created'.
        this._mapId = global.window_manager.connect('map', (_wm, actor) => this._track(actor.meta_window));
        for (const actor of global.get_window_actors())
            this._track(actor.meta_window);
    }

    disable() {
        for (const id of this._displayIds)
            global.display.disconnect(id);
        global.window_manager.disconnect(this._mapId);
        for (const [win, ids] of this._windows) {
            for (const id of ids)
                win.disconnect(id);
        }
        if (this._idleId)
            GLib.source_remove(this._idleId);
        this._windows = null;
        this._pending = null;
        this._displayIds = null;
        this._mapId = 0;
        this._idleId = 0;
    }

    _track(win) {
        if (!win || this._windows.has(win))
            return;
        if (win.get_gtk_application_id() !== APP_ID && win.get_wm_class() !== APP_ID)
            return;
        const recheck = () => this._queueRaise(win);
        this._windows.set(win, [
            win.connect('notify::fullscreen', recheck),
            win.connect('notify::minimized', recheck),
            win.connect('notify::above', recheck),
            win.connect('unmanaged', () => this._untrack(win)),
        ]);
        this._queueRaise(win);
    }

    _untrack(win) {
        for (const id of this._windows.get(win) ?? [])
            win.disconnect(id);
        this._windows.delete(win);
        this._pending.delete(win);
    }

    _isSaver(win) {
        return this._windows.has(win) && win.is_fullscreen();
    }

    _onFocusChanged() {
        const focus = global.display.focus_window;
        if (!focus || this._isSaver(focus))
            return;
        // Another window took the focus while the screensaver is open.
        for (const win of this._windows.keys()) {
            if (this._isSaver(win))
                this._queueRaise(win);
        }
    }

    _queueRaise(win) {
        if (!this._isSaver(win))
            return;
        this._pending.add(win);
        this._idleId ||= GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
            this._idleId = 0;
            this._raisePending();
            return GLib.SOURCE_REMOVE;
        });
    }

    _raisePending() {
        let last = null;
        for (const win of this._pending) {
            if (!this._isSaver(win))
                continue;
            if (win.minimized)
                win.unminimize();
            if (!win.is_above())
                win.make_above();
            if (!win.is_on_all_workspaces())
                win.stick();
            last = win;
        }
        this._pending.clear();
        const focus = global.display.focus_window;
        if (last && !(focus && this._isSaver(focus)))
            Main.activateWindow(last);
    }
}
