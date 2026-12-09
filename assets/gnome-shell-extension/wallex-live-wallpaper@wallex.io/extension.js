import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import { Extension } from 'resource:///org/gnome/shell/extensions/extension.js';

const APP_ID = 'io.wallex.LiveWallpaper';

export default class WallexLiveWallpaperExtension extends Extension {
    enable() {
        this._trackedActors = new Map();
        this._windowCreatedId = global.display.connect('window-created', (_display, win) => {
            this._maybeAttach(win);
        });
        for (const actor of global.get_window_actors()) {
            this._maybeAttach(actor.meta_window);
        }
        this._fullscreenId = global.display.connect('in-fullscreen-changed', () => {
            this._writeState();
        });
        this._writeState();
    }

    disable() {
        if (this._windowCreatedId) {
            global.display.disconnect(this._windowCreatedId);
            this._windowCreatedId = 0;
        }
        if (this._fullscreenId) {
            global.display.disconnect(this._fullscreenId);
            this._fullscreenId = 0;
        }
        for (const [actor, origParent] of this._trackedActors.entries()) {
            try {
                if (actor.get_parent() === Main.layoutManager._backgroundGroup && origParent) {
                    Main.layoutManager._backgroundGroup.remove_child(actor);
                    origParent.add_child(actor);
                }
            } catch (_e) {}
        }
        this._trackedActors.clear();
    }

    _isLiveWallpaperWindow(win) {
        if (!win) return false;
        const appId = win.get_gtk_application_id?.() || '';
        const wmClass = win.get_wm_class?.() || '';
        return appId === APP_ID || wmClass === APP_ID;
    }

    _maybeAttach(win) {
        if (!this._isLiveWallpaperWindow(win)) return;
        GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
            const actor = win.get_compositor_private();
            if (!actor) return GLib.SOURCE_REMOVE;

            const monitor = Main.layoutManager.primaryMonitor;
            if (monitor) {
                win.move_resize_frame(false, monitor.x, monitor.y, monitor.width, monitor.height);
            }
            if (win.make_below) win.make_below();
            if (win.stick) win.stick();

            const origParent = actor.get_parent();
            if (origParent && origParent !== Main.layoutManager._backgroundGroup) {
                this._trackedActors.set(actor, origParent);
                origParent.remove_child(actor);
                Main.layoutManager._backgroundGroup.add_child(actor);
                actor.set_reactive(false);
                if (monitor) {
                    actor.set_position(monitor.x, monitor.y);
                    actor.set_size(monitor.width, monitor.height);
                }
            }
            win.connect('unmanaged', () => {
                this._trackedActors.delete(actor);
            });
            return GLib.SOURCE_REMOVE;
        });
    }

    _writeState() {
        try {
            const inFs = Main.layoutManager.monitors.some((m) => m.inFullscreen);
            const path = GLib.build_filenamev([GLib.get_user_cache_dir(), 'wallex', 'gnome_fullscreen_state']);
            GLib.mkdir_with_parents(GLib.path_get_dirname(path), 0o755);
            GLib.file_set_contents(path, inFs ? '1' : '0');
        } catch (_e) {}
    }
}
