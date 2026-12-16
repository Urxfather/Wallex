// Keeps the renderer's MetaWindow minimized / at-bottom / positioned so it
// never paints on top while its wl_surface keeps committing for the
// Clutter.Clone. Driven by JSON state in the window title:
//   @<APP_ID>!<json>|<monitor_index>

import Clutter from 'gi://Clutter';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import * as Wallpaper from './wallpaper.js';

const APPLICATION_ID = Wallpaper.APPLICATION_ID;
const TITLE_PREFIX = `@${APPLICATION_ID}!`;

class ManagedWindow {
    constructor(window, launcher, actor = null, onUnmanaged = null) {
        this._window = window;
        this._launcher = launcher;
        this._actor = null;
        this._actorLastChildId = 0;
        this._actorDestroyId = 0;
        this._scanoutBlocker = null;
        this._signals = [];
        this._refreshIdleId = 0;
        this._states = {
            keepAtBottom: false,
            keepMinimized: false,
            keepPosition: false,
            position: [0, 0],
        };

        this.attachActor(actor ?? window.get_compositor_private?.() ?? null);

        this._signals.push(window.connect('notify::title',
            () => this._parseTitle()));

        this._signals.push(window.connect_after('raised', () => {
            if (this._states.keepAtBottom)
                this._queueRefresh();
        }));

        // Some shells try to promote our window to "above"; revert.
        this._signals.push(window.connect('notify::above', () => {
            if (this._states.keepAtBottom && this._window.above)
                this._queueRefresh();
        }));

        this._signals.push(window.connect('notify::minimized', () => {
            if (this._states.keepMinimized && !this._window.minimized)
                this._queueRefresh();
        }));

        this._signals.push(window.connect('position-changed', () => {
            if (this._states.keepPosition)
                this._queueRefresh();
        }));

        if (onUnmanaged) {
            this._signals.push(window.connect('unmanaged', () => {
                onUnmanaged();
            }));
        }

        this._parseTitle();
    }

    setLauncher(launcher) {
        this._launcher = launcher;
        this._queueRefresh();
    }

    attachActor(actor) {
        if (!actor || this._actor === actor)
            return;
        this._detachActor();
        if (typeof Clutter.Actor !== 'function' ||
            typeof actor.add_child !== 'function')
            return;

        // Mutter promotes an unobscured monitor-sized top MetaWindowActorWayland
        // to KMS direct scanout when its last child is surface_container, which
        // bypasses Clutter stage composition and hides GNOME Shell's uiGroup
        // (top panel / dock) on an empty desktop if the actor is ever mapped.
        // Keeping a zero-sized hidden child last disables direct scanout for
        // this source actor without affecting Clutter.Clone rendering.
        const blocker = new Clutter.Actor({
            name: 'waywallen-scanout-blocker',
            width: 0,
            height: 0,
            opacity: 0,
            reactive: false,
            visible: false,
        });
        this._actor = actor;
        this._scanoutBlocker = blocker;
        actor.add_child(blocker);
        if (typeof actor.set_child_above_sibling === 'function' &&
            actor.get_last_child?.() !== blocker)
            actor.set_child_above_sibling(blocker, null);

        if (typeof actor.connect === 'function') {
            this._actorLastChildId = actor.connect('notify::last-child', () => {
                if (!this._actor || !this._scanoutBlocker)
                    return;
                if (this._scanoutBlocker.get_parent?.() === this._actor &&
                    this._actor.get_last_child?.() !== this._scanoutBlocker)
                    this._actor.set_child_above_sibling?.(this._scanoutBlocker, null);
            });
            this._actorDestroyId = actor.connect('destroy', () => {
                this._cancelRefresh();
                this._actor = null;
                this._actorLastChildId = 0;
                this._actorDestroyId = 0;
                this._scanoutBlocker = null;
            });
        }
        this._queueRefresh();
    }

    _detachActor() {
        const actor = this._actor;
        const lastChildId = this._actorLastChildId;
        const destroyId = this._actorDestroyId;
        const blocker = this._scanoutBlocker;
        this._actor = null;
        this._actorLastChildId = 0;
        this._actorDestroyId = 0;
        this._scanoutBlocker = null;

        if (actor && lastChildId) {
            try { actor.disconnect(lastChildId); } catch (_e) {}
        }
        if (actor && destroyId) {
            try { actor.disconnect(destroyId); } catch (_e) {}
        }
        if (blocker) {
            try { blocker.destroy(); } catch (_e) {}
        }
    }

    _parseTitle() {
        const title = this._window?.title;
        if (!title || !title.startsWith(TITLE_PREFIX))
            return;
        // Title: @<APP_ID>!<json>|<idx>
        const after = title.slice(TITLE_PREFIX.length);
        const pipe = after.indexOf('|');
        const jsonStr = pipe >= 0 ? after.slice(0, pipe) : after;
        try {
            const parsed = JSON.parse(jsonStr);
            this._states = {...this._states, ...parsed};
        } catch (_e) {
            // Malformed title from the renderer; keep previous state.
        }
        this._queueRefresh();
    }

    _queueRefresh() {
        if (!this._window || !this._actor || this._refreshIdleId)
            return;
        // Mutter clears CALC_SHOWING after emitting map, so minimizing inside
        // that signal can lose the visibility update. Apply state from idle.
        this._refreshIdleId = GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
            this._refreshIdleId = 0;
            this._refresh();
            return GLib.SOURCE_REMOVE;
        });
    }

    _cancelRefresh() {
        if (this._refreshIdleId) {
            GLib.source_remove(this._refreshIdleId);
            this._refreshIdleId = 0;
        }
    }

    _refresh() {
        if (!this._window || !this._actor ||
            this._window.get_compositor_private?.() !== this._actor)
            return;
        if (this._states.keepAtBottom && this._window.above)
            this._window.unmake_above();
        if (this._states.keepMinimized && !this._window.minimized) {
            this._minimize();
        } else if (this._states.keepAtBottom && !this._window.minimized) {
            this._window.lower();
        }
        if (this._states.keepPosition) {
            const [x, y] = this._states.position;
            this._window.move_frame(true, x, y);
        }
        // Minimize before setting the native exclusion, which disables minimizing.
        this._launcher?.setWindowListVisible(this._window, false);
    }

    _minimize() {
        const actor = this._actor ?? this._window.get_compositor_private?.();
        if (actor) {
            actor.remove_all_transitions?.();
            Main.wm?.skipNextEffect?.(actor);
        }
        // Mutter cannot minimize skip-taskbar windows. Clear the exclusion
        // temporarily and restore it before the queued visibility update.
        const wasSkipped = this._window.skip_taskbar;
        if (wasSkipped)
            this._launcher?.setWindowListVisible(this._window, true);
        try {
            this._window.minimize();
        } finally {
            if (wasSkipped)
                this._launcher?.setWindowListVisible(this._window, false);
        }
    }

    disconnect() {
        this._cancelRefresh();
        this._detachActor();
        if (!this._window)
            return;
        for (const id of this._signals) {
            try { this._window.disconnect(id); } catch (_e) {}
        }
        this._signals = [];
        this._window = null;
        this._launcher = null;
    }
}

export class WindowManager {
    constructor() {
        this._managed = new Map();   // MetaWindow -> ManagedWindow
        this._createdId = 0;
        this._mapId = 0;
        this._focusId = 0;
        // Used to verify window ownership via Meta.WaylandClient.owns_window.
        this._launcher = null;
    }

    setLauncher(launcher) {
        this._launcher = launcher;
        for (const mw of this._managed.values())
            mw.setLauncher(launcher);
        this._scanExistingWindows();
        this._guardFocus();
    }

    enable() {
        if (global.display?.connect) {
            this._createdId = global.display.connect('window-created',
                (_display, win) => this._onWindowCreated(win));
            this._focusId = global.display.connect('notify::focus-window',
                () => this._guardFocus());
        }
        this._mapId = global.window_manager.connect_after('map',
            (_wm, actor) => this._onMap(actor));
        this._scanExistingWindows();
        this._guardFocus();
    }

    _matches(win) {
        if (!win)
            return false;
        // Three acceptance gates: title match, GTK application ID, or wayland-client ownership.
        const titleOk = win.title?.startsWith(TITLE_PREFIX);
        const appIdOk = win.get_gtk_application_id?.() === APPLICATION_ID ||
            win.get_wm_class?.() === APPLICATION_ID;
        const ownsOk = this._launcher?.ownsWindow?.(win);
        return Boolean(titleOk || appIdOk || ownsOk);
    }

    _guardFocus() {
        const fw = global.display?.focus_window ?? global.display?.get_focus_window?.();
        if (!this._matches(fw))
            return;
        // Manage the window via ManagedWindow so _minimize() temporarily clears
        // skip_taskbar before calling minimize() (Mutter forbids minimizing skip_taskbar windows).
        this._manage(fw, fw.get_compositor_private?.() ?? null);
        try { fw.lower?.(); } catch (_e) {}
        try {
            const ws = global.workspace_manager?.get_active_workspace?.();
            const fallback = (global.display?.get_tab_list?.(Meta.TabList.NORMAL, ws) ?? [])
                .find(w => w && w !== fw && !this._matches(w) && !w.minimized);
            if (fallback?.activate) {
                fallback.activate(global.get_current_time?.() ?? 0);
            } else {
                // No normal application is open (e.g. fresh login): clear Mutter input focus
                // so GNOME Shell / top-panel indicators report Desktop instead of the renderer.
                global.display?.unset_input_focus?.(global.get_current_time?.() ?? 0);
                global.stage?.set_key_focus?.(null);
            }
        } catch (_e) {}
    }

    _onWindowCreated(win) {
        if (!this._matches(win))
            return;
        // Complete mapping without an async Shell animation racing with minimization.
        const actor = win.get_compositor_private?.();
        if (actor)
            Main.wm?.skipNextEffect?.(actor);
        if (global.display?.focus_window === win)
            this._guardFocus();
    }

    _scanExistingWindows() {
        const windows = global.display?.list_all_windows?.() ?? [];
        for (const win of windows) {
            if (!this._matches(win))
                continue;
            const actor = win.get_compositor_private?.();
            if (win.showing_on_its_workspace?.() || actor?.visible)
                this._manage(win, actor);
            else if (actor)
                Main.wm?.skipNextEffect?.(actor);
        }
    }

    _onMap(actor) {
        const win = actor?.get_meta_window?.();
        if (!this._matches(win))
            return;
        this._manage(win, actor);
        this._guardFocus();
    }

    _manage(win, actor = null) {
        const resolvedActor = actor ?? win.get_compositor_private?.() ?? null;
        const existing = this._managed.get(win);
        if (existing) {
            existing.setLauncher(this._launcher);
            existing.attachActor(resolvedActor);
            return;
        }
        const mw = new ManagedWindow(win, this._launcher, resolvedActor, () => {
            const entry = this._managed.get(win);
            if (entry) {
                entry.disconnect();
                this._managed.delete(win);
            }
        });
        this._managed.set(win, mw);
    }

    disable() {
        if (this._createdId) {
            global.display?.disconnect?.(this._createdId);
            this._createdId = 0;
        }
        if (this._focusId) {
            global.display?.disconnect?.(this._focusId);
            this._focusId = 0;
        }
        if (this._mapId) {
            global.window_manager.disconnect(this._mapId);
            this._mapId = 0;
        }
        for (const mw of this._managed.values())
            mw.disconnect();
        this._managed.clear();
        this._launcher = null;
    }
}
