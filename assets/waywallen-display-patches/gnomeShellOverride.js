import Clutter from 'gi://Clutter';
import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';

import {InjectionManager} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Background from 'resource:///org/gnome/shell/ui/background.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Workspace from 'resource:///org/gnome/shell/ui/workspace.js';
import * as WorkspaceThumbnail from 'resource:///org/gnome/shell/ui/workspaceThumbnail.js';
import * as Volume from 'resource:///org/gnome/shell/ui/status/volume.js';

import * as Wallpaper from './wallpaper.js';
import {BlurController} from './blur.js';
import {PauseEffectKind} from './controlCodec.js';
import {DesktopAudioController} from './desktopAudio.js';

const APPLICATION_ID = Wallpaper.APPLICATION_ID;

export class GnomeShellOverride {
    constructor(settings) {
        this._injection = new InjectionManager();
        this._settings = settings;
        // LiveWallpaper unregisters itself before releasing its actors and callbacks.
        this._wallpaperActors = new Set();
        this._desktopPresentation = new Map();
        this._rendererAvailable = false;
        this._rendererLauncher = null;
        this._syncIdleId = 0;
        this._bmsLiveTimerId = 0;
        this._uiGroupSyncTimerId = 0;
        this._sessionModeId = 0;
        this._screenShieldId = 0;
        this._monitorsChangedId = 0;
        this._bgGroupChildAddedId = 0;
        this._uiGroupChildAddedId = 0;
        this._extStateChangedId = 0;
        this._bmsDashUpdateIds = [];
        this._bmsDashObj = null;
        this._overviewSignals = [];
        this._inSyncAllSurfaces = false;
        this._origFocusAppDesc = null;
        this._focusAppNotifyId = 0;
        this._lastOverviewSourceKey = '';
        this._desktopAudio = null;
    }

    enable() {
        const self = this;
        const roundOverviewCorners = this._settings?.get_boolean('overview-rounded-corners') ?? false;

        this._injection.overrideMethod(
            Background.BackgroundManager.prototype,
            '_createBackgroundActor',
            originalMethod => function () {
                const backgroundActor = originalMethod.call(this);
                const role = this._container === Main.layoutManager._backgroundGroup
                    ? Wallpaper.WallpaperRole.Desktop
                    : Wallpaper.WallpaperRole.Other;
                if (this.waywallenActor && !this.waywallenActor._wwDestroyed &&
                    this.waywallenActor._backgroundActor !== backgroundActor) {
                    try { this.waywallenActor.destroy(); } catch (_e) {}
                }
                this.waywallenActor = self._attachToBackgroundActor(
                    backgroundActor, role, roundOverviewCorners);
                return backgroundActor;
            });

        // Hide the renderer windows from various enumerations and focus queries.
        // Match by title, GTK application ID, WM class, or Wayland client ownership
        // so it can never leak into top-panel app menus or switchers.
        const isRenderer = w => Boolean(
            w?.title?.includes(APPLICATION_ID) ||
            w?.get_gtk_application_id?.() === APPLICATION_ID ||
            w?.get_wm_class?.() === APPLICATION_ID ||
            self._rendererLauncher?.ownsWindow?.(w)
        );

        this._injection.overrideMethod(
            Meta.Display.prototype, 'get_focus_window',
            originalMethod => function () {
                const win = originalMethod.call(this);
                return isRenderer(win) ? null : win;
            });

        // Wrap Shell.WindowTracker.prototype.focus_app so C-side focus_app updates on empty
        // desktops (e.g. fresh login) never expose the renderer to top-panel indicators.
        const trackerProto = Shell.WindowTracker.prototype;
        this._origFocusAppDesc = Object.getOwnPropertyDescriptor(trackerProto, 'focus_app');
        if (this._origFocusAppDesc?.configurable && this._origFocusAppDesc.get) {
            const origGet = this._origFocusAppDesc.get;
            Object.defineProperty(trackerProto, 'focus_app', {
                configurable: true,
                get() {
                    const app = origGet.call(this);
                    if (!app)
                        return null;
                    const focusWin = global.display?.focus_window;
                    if (isRenderer(focusWin) || app.get_id?.()?.includes(APPLICATION_ID))
                        return null;
                    return app;
                },
            });
        }
        const tracker = Shell.WindowTracker.get_default?.();
        if (tracker?.connect) {
            this._focusAppNotifyId = tracker.connect('notify::focus-app', () => {
                const focusWin = global.display?.focus_window;
                if (isRenderer(focusWin)) {
                    try {
                        global.display?.unset_input_focus?.(global.get_current_time?.() ?? 0);
                        global.stage?.set_key_focus?.(null);
                    } catch (_e) {}
                }
            });
        }

        this._injection.overrideMethod(
            Shell.Global.prototype, 'get_window_actors',
            originalMethod => function (hideRenderer = true) {
                const list = originalMethod.call(this);
                return hideRenderer
                    ? list.filter(a => !isRenderer(a.meta_window))
                    : list;
            });

        this._injection.overrideMethod(
            Workspace.Workspace.prototype, '_isOverviewWindow',
            originalMethod => function (window) {
                return isRenderer(window)
                    ? false
                    : originalMethod.apply(this, [window]);
            });

        this._injection.overrideMethod(
            WorkspaceThumbnail.WorkspaceThumbnail.prototype, '_isOverviewWindow',
            originalMethod => function (window) {
                return isRenderer(window)
                    ? false
                    : originalMethod.apply(this, [window]);
            });

        this._injection.overrideMethod(
            Meta.Display.prototype, 'get_tab_list',
            originalMethod => function (type, workspace) {
                const ws = originalMethod.apply(this, [type, workspace]);
                return ws.filter(w => !isRenderer(w));
            });

        this._injection.overrideMethod(
            Shell.WindowTracker.prototype, 'get_window_app',
            originalMethod => function (window) {
                return isRenderer(window)
                    ? null
                    : originalMethod.apply(this, [window]);
            });

        this._injection.overrideMethod(
            Shell.App.prototype, 'get_windows',
            originalMethod => function () {
                return originalMethod.call(this).filter(w => !isRenderer(w));
            });

        this._injection.overrideMethod(
            Shell.App.prototype, 'get_n_windows',
            _ => function () {
                return this.get_windows().length;
            });

        this._injection.overrideMethod(
            Shell.AppSystem.prototype, 'get_running',
            originalMethod => function () {
                return originalMethod.call(this).filter(a => a.get_n_windows() > 0);
            });

        this._readOverviewPrefs();
        this._overviewSettingsIds = [];
        if (this._settings) {
            for (const key of [
                'overview-wallpaper',
                'overview-blur',
                'overview-blur-strength',
            ]) {
                this._overviewSettingsIds.push(
                    this._settings.connect(`changed::${key}`,
                        () => this._onOverviewPrefsChanged()));
            }
        }

        this._setupOverviewBackdrop();

        // Synchronize actors after unlock, monitor layout changes, or late desktop actor swaps.
        if (Main.sessionMode?.connect) {
            this._sessionModeId = Main.sessionMode.connect('updated', () => {
                if (!Main.sessionMode.isLocked)
                    this._scheduleFullSync('session-unlocked');
            });
        }
        if (Main.screenShield?.connect) {
            this._screenShieldId = Main.screenShield.connect('locked-changed', () => {
                if (!Main.screenShield.locked)
                    this._scheduleFullSync('shield-unlocked');
            });
        }
        if (Main.layoutManager?.connect) {
            this._monitorsChangedId = Main.layoutManager.connect('monitors-changed', () => {
                this._scheduleFullSync('monitors-changed');
            });
        }
        if (Main.layoutManager?._backgroundGroup?.connect) {
            this._bgGroupChildAddedId = Main.layoutManager._backgroundGroup.connect(
                'child-added',
                (_group, child) => {
                    if (child instanceof Meta.BackgroundActor &&
                        !this._hasLiveWallpaper(child))
                        this._scheduleFullSync('desktop-actor-added');
                });
        }
        // Catch dock/taskbar containers or extensions (dash-to-dock / blur-my-shell)
        // that finish initializing AFTER login live restoration starts.
        // Coalesce with a short timer and filter to Shell/BMS chrome actors so tooltips,
        // app-grid drags, and popups never force synchronous surface scans per child.
        if (Main.uiGroup?.connect) {
            this._uiGroupChildAddedId = Main.uiGroup.connect('child-added', (_group, child) => {
                const name = child?.get_name?.() ?? '';
                if (name && !name.includes('bms-') && !name.includes('dash') &&
                    !name.includes('panel') && !name.includes('popup') &&
                    !name.includes('dock'))
                    return;
                this._bindBmsDashSignals();
                if (!this._uiGroupSyncTimerId) {
                    this._uiGroupSyncTimerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 180, () => {
                        this._uiGroupSyncTimerId = 0;
                        if (this._hasUnsyncedBlurMyShellSurface())
                            this._scheduleFullSync('ui-group-child-added');
                        return GLib.SOURCE_REMOVE;
                    });
                }
            });
        }
        if (Main.extensionManager?.connect) {
            this._extStateChangedId = Main.extensionManager.connect(
                'extension-state-changed',
                () => {
                    this._bindBmsDashSignals();
                    if (this._hasUnsyncedBlurMyShellSurface())
                        this._scheduleFullSync('extension-state-changed');
                });
        }
        this._bindBmsDashSignals();

        if (!Main.sessionMode.isLocked)
            this._reloadBackgrounds();

        // Smart desktop-only live wallpaper audio gating (auto mute/unmute without restarting video)
        try {
            this._desktopAudio = new DesktopAudioController({
                env: {
                    main: Main,
                    global,
                    meta: Meta,
                    isRenderer,
                },
                getMixerControl: () => Volume?.getMixerControl?.() ?? null,
            });
            this._desktopAudio.enable();
        } catch (e) {
            console.warn(`[waywallen] Failed starting desktop audio controller: ${e}`);
        }
    }

    _readOverviewPrefs() {
        this._overviewWallpaper =
            this._settings?.get_boolean('overview-wallpaper') ?? true;
        this._overviewBlur = this._settings?.get_boolean('overview-blur') ?? true;
        this._overviewStrength = this._settings?.get_int('overview-blur-strength') ?? 30;
    }

    _onOverviewPrefsChanged() {
        this._readOverviewPrefs();
        for (const entry of this._overviewClones || [])
            this._applyOverviewBlur(entry.blurController);
        try { this._syncOverviewBackdrop(); } catch (_e) {}
    }

    _applyOverviewBlur(controller) {
        const enabled = this._overviewWallpaper &&
            this._overviewBlur && this._overviewStrength > 0;
        controller?.setState(enabled, enabled, this._overviewStrength);
    }

    disable() {
        if (this._desktopAudio) {
            try { this._desktopAudio.disable(); } catch (_e) {}
            this._desktopAudio = null;
        }
        if (this._syncIdleId) {
            GLib.source_remove(this._syncIdleId);
            this._syncIdleId = 0;
        }
        if (this._bmsLiveTimerId) {
            GLib.source_remove(this._bmsLiveTimerId);
            this._bmsLiveTimerId = 0;
        }
        if (this._uiGroupSyncTimerId) {
            GLib.source_remove(this._uiGroupSyncTimerId);
            this._uiGroupSyncTimerId = 0;
        }
        if (this._sessionModeId) {
            try { Main.sessionMode?.disconnect(this._sessionModeId); } catch (_e) {}
            this._sessionModeId = 0;
        }
        if (this._screenShieldId) {
            try { Main.screenShield?.disconnect(this._screenShieldId); } catch (_e) {}
            this._screenShieldId = 0;
        }
        if (this._monitorsChangedId) {
            try { Main.layoutManager?.disconnect(this._monitorsChangedId); } catch (_e) {}
            this._monitorsChangedId = 0;
        }
        if (this._bgGroupChildAddedId) {
            try { Main.layoutManager?._backgroundGroup?.disconnect(this._bgGroupChildAddedId); } catch (_e) {}
            this._bgGroupChildAddedId = 0;
        }
        if (this._uiGroupChildAddedId) {
            try { Main.uiGroup?.disconnect(this._uiGroupChildAddedId); } catch (_e) {}
            this._uiGroupChildAddedId = 0;
        }
        if (this._extStateChangedId) {
            try { Main.extensionManager?.disconnect(this._extStateChangedId); } catch (_e) {}
            this._extStateChangedId = 0;
        }
        for (const id of this._bmsDashUpdateIds || []) {
            try { this._bmsDashObj?.disconnect(id); } catch (_e) {}
        }
        this._bmsDashUpdateIds = [];
        this._bmsDashObj = null;
        if (this._focusAppNotifyId) {
            try { Shell.WindowTracker.get_default?.()?.disconnect(this._focusAppNotifyId); } catch (_e) {}
            this._focusAppNotifyId = 0;
        }
        if (this._origFocusAppDesc) {
            try {
                Object.defineProperty(Shell.WindowTracker.prototype, 'focus_app', this._origFocusAppDesc);
            } catch (_e) {}
            this._origFocusAppDesc = null;
        }
        for (const id of this._overviewSettingsIds || []) {
            try { this._settings?.disconnect(id); } catch (_e) {}
        }
        this._overviewSettingsIds = [];
        this._injection.clear();
        const actors = [...this._wallpaperActors];
        this._wallpaperActors.clear();
        this._desktopPresentation.clear();
        for (const a of actors) {
            try { a.destroy(); } catch (_e) {}
        }
        this._syncBlurMyShellCache(false);
        this._teardownOverviewBackdrop();
        if (!Main.sessionMode.isLocked)
            this._reloadBackgrounds();

        // Smart desktop-only live wallpaper audio gating (auto mute/unmute without restarting video)
        try {
            this._desktopAudio = new DesktopAudioController({
                env: {
                    main: Main,
                    global,
                    meta: Meta,
                    isRenderer,
                },
                getMixerControl: () => Volume?.getMixerControl?.() ?? null,
            });
            this._desktopAudio.enable();
        } catch (e) {
            console.warn(`[waywallen] Failed starting desktop audio controller: ${e}`);
        }
    }

    // --- Overview backdrop -------------------------------------------------
    // The overview is a component layered over the workspaces, so its own
    // background (the dark margin ring around the rounded workspace previews,
    // normally the stage-bottom SystemBackground) should read as a BLURRED
    // wallpaper — while the workspace previews themselves stay sharp, since
    // the wallpaper is a per-workspace concept. We drop a monitor-filling,
    // blurred renderer clone at the bottom of overviewGroup for those
    // margins; the opaque WorkspaceBackgrounds (carrying the sharp live
    // wallpaper via LiveWallpaper) sit above it and cover the center.
    // overviewGroup is hidden while the overview is closed, so these clones
    // only paint while it's open.
    _setupOverviewBackdrop() {
        try {
            this._overviewClones = [];
            this._overviewGroup = Main.layoutManager.overviewGroup;
            this._overviewSignals = [];
            if (Main.overview?.connect) {
                this._overviewSignals.push(
                    Main.overview.connect('showing', () => {
                        try { this._syncOverviewBackdrop(); } catch (_e) {}
                    }),
                    Main.overview.connect('shown', () => {
                        try { this._syncOverviewBackdrop(); } catch (_e) {}
                    }),
                    Main.overview.connect('hidden', () => {
                        try { this._invalidateOverviewClones(); } catch (_e) {}
                    })
                );
            }
            if (Main.overview?.visible) {
                try { this._syncOverviewBackdrop(); } catch (_e) {}
            }
            // Keep our clones correctly stacked: just above blur-my-shell's
            // overview background group if present (so our wallpaper shows
            // over its static blur), otherwise at the very bottom. Re-evaluate
            // on any structural change, because blur-my-shell re-inserts its
            // own group at index 0 whenever another child is added.
            const reposition = () => {
                if (this._overviewClones?.length > 0) {
                    try { this._repositionOverviewBackdrop(); } catch (_e) {}
                }
            };
            this._overviewChildAdded = this._overviewGroup.connect('child-added', reposition);
            this._overviewChildRemoved = this._overviewGroup.connect('child-removed', reposition);
        } catch (_e) {}
    }

    _bmsOverviewGroup() {
        try {
            return this._overviewGroup.get_children().find(c => {
                const name = c?.get_name?.();
                return name === 'bms-overview-backgrounds' || name === 'bms-overview-backgroundgroup';
            }) ?? null;
        } catch (_e) {
            return null;
        }
    }

    _repositionOverviewBackdrop() {
        const group = this._overviewGroup;
        if (!group)
            return;
        const bms = this._bmsOverviewGroup();
        for (const entry of [...(this._overviewClones || [])]) {
            if (entry.destroyed)
                continue;
            try {
                if (entry.clone.get_parent() !== group)
                    continue;
                if (bms)
                    group.set_child_above_sibling(entry.clone, bms);
                else
                    group.set_child_below_sibling(entry.clone, null);
            } catch (_e) {
                entry.destroyed = true;
                this._overviewClones = this._overviewClones.filter(c => c !== entry);
            }
        }
    }

    _invalidateOverviewClones() {
        for (const entry of [...(this._overviewClones || [])]) {
            entry.destroyed = true;
            entry.blurController?.destroy();
            try { this._overviewGroup?.remove_child(entry.clone); } catch (_e) {}
            try { entry.clone.destroy(); } catch (_e) {}
        }
        this._overviewClones = [];
    }

    _syncOverviewBackdrop() {
        if (!this._overviewWallpaper || !Main.overview?.visible) {
            this._invalidateOverviewClones();
            return;
        }
        // When Blur my Shell's own OverviewBlur is active and mounted in overviewGroup,
        // avoid creating a second full-screen live Shell.BlurEffect clone over it (major FPS saver).
        if (global.blur_my_shell?._overview_blur?.enabled && this._bmsOverviewGroup()) {
            this._invalidateOverviewClones();
            return;
        }

        const group = this._overviewGroup;

        const actors = global.display.list_all_windows()
            .map(window => window.get_compositor_private())
            .filter(actor => actor);
        const renderers = actors.filter(a =>
            a?.meta_window?.title?.includes(APPLICATION_ID) &&
            Wallpaper.rendererPresentationReady(a));
        const currentSources = new Set(renderers);
        const nMonitors = global.display.get_n_monitors();

        for (let m = 0; m < nMonitors; m++) {
            const src = renderers.find(a => a.meta_window.get_monitor() === m);
            if (!src || src.width <= 0)
                continue;
            const geom = global.display.get_monitor_geometry(m);
            let entry = this._overviewClones.find(c => c.monitor === m);
            if (!entry || entry.clone.source !== src) {
                if (entry) {
                    entry.blurController?.destroy();
                    try { group.remove_child(entry.clone); } catch (_e2) {}
                    try { entry.clone.destroy(); } catch (_e2) {}
                    this._overviewClones = this._overviewClones.filter(c => c !== entry);
                }
                const clone = new Clutter.Clone({
                    source: src,
                    opacity: 0,
                });
                const blurController = new BlurController(
                    clone, 'waywallen-overview-blur');
                this._applyOverviewBlur(blurController);
                group.add_child(clone);
                clone.ease({
                    opacity: 255, duration: 400,
                    mode: Clutter.AnimationMode.EASE_OUT_QUAD,
                });
                entry = {clone, monitor: m, blurController, destroyed: false};
                clone.connect('destroy', () => {
                    entry.destroyed = true;
                    entry.blurController?.destroy();
                    this._overviewClones = this._overviewClones.filter(c => c !== entry);
                });
                this._overviewClones.push(entry);
            }
            const sx = geom.width / src.width;
            const sy = geom.height / src.height;
            entry.clone.set_position(geom.x, geom.y);
            entry.clone.set_scale(sx, sy);
        }

        // prune clones whose renderer disappeared (e.g. it restarted)
        for (const entry of [...this._overviewClones]) {
            if (!currentSources.has(entry.clone.source)) {
                entry.blurController?.destroy();
                try { group.remove_child(entry.clone); } catch (_e) {}
                try { entry.clone.destroy(); } catch (_e) {}
                this._overviewClones = this._overviewClones.filter(c => c !== entry);
            }
        }

        this._repositionOverviewBackdrop();

        const sourceKey = renderers
            .map(a => `${a.meta_window?.get_monitor?.() ?? 0}:${a.width}x${a.height}`)
            .sort()
            .join('|');
        if (sourceKey !== this._lastOverviewSourceKey) {
            this._lastOverviewSourceKey = sourceKey;
            if (renderers.length > 0 && this._rendererAvailable)
                this._scheduleFullSync('overview-sources-changed');
        }
    }

    _teardownOverviewBackdrop() {
        try {
            for (const id of this._overviewSignals || []) {
                try { Main.overview?.disconnect(id); } catch (_e) {}
            }
            this._overviewSignals = [];
            for (const id of ['_overviewChildAdded', '_overviewChildRemoved']) {
                if (this[id]) {
                    try { this._overviewGroup?.disconnect(this[id]); } catch (_e) {}
                    this[id] = 0;
                }
            }
            for (const entry of [...(this._overviewClones || [])]) {
                entry.blurController?.destroy();
                try { this._overviewGroup?.remove_child(entry.clone); } catch (_e) {}
                try { entry.clone.destroy(); } catch (_e) {}
            }
            this._overviewClones = [];
        } catch (_e) {}
    }

    applyControlFrame(frame) {
        const key = this._geometryKey(frame.geometry);
        if (frame.type === 'reset') {
            this._desktopPresentation.delete(key);
            this._syncDesktopPresentation(key);
            return true;
        }

        if (frame.type === 'connection' || frame.type === 'presentation-snapshot') {
            const current = this._desktopPresentation.get(key);
            if (frame.type === 'presentation-snapshot' && !current)
                return false;
            if (current &&
                (frame.presentation.config.generation <= current.config.generation ||
                 frame.presentation.state.generation <=
                    current.state.generation))
                return false;
            this._desktopPresentation.set(key, frame.presentation);
            this._syncDesktopPresentation(key);
            return true;
        }

        const current = this._desktopPresentation.get(key);
        const state = frame.state;
        if (!current || state.configGeneration !== current.config.generation ||
            state.generation <= current.state.generation ||
            (current.config.pauseEffect.kind === PauseEffectKind.NONE &&
             state.pauseEffect.active))
            return false;
        current.state = state;
        this._syncDesktopPresentation(key);
        return true;
    }

    resetPresentation() {
        this._desktopPresentation.clear();
        for (const actor of this._wallpaperActors) {
            if (actor.role === Wallpaper.WallpaperRole.Desktop)
                actor.setPresentation(null);
        }
    }

    setRendererAvailable(available) {
        if (this._rendererAvailable === available)
            return;
        this._rendererAvailable = available;
        for (const actor of this._wallpaperActors) {
            try { actor.setRendererAvailable(available); } catch (_e) {}
        }
        if (available) {
            this._scheduleFullSync('renderer-available');
        } else {
            this._stopBmsLiveTimer();
            this._syncBlurMyShellCache(false);
        }
    }

    setRendererLauncher(launcher) {
        this._rendererLauncher = launcher;
        for (const actor of this._wallpaperActors) {
            try { actor.setRendererLauncher(launcher); } catch (_e) {}
        }
        if (launcher && this._rendererAvailable)
            this._scheduleFullSync('renderer-launcher');
    }

    _geometryKey(geometry) {
        return `${geometry.x}:${geometry.y}:${geometry.width}:${geometry.height}`;
    }

    _actorGeometryKey(actor) {
        const geometry = global.display.get_monitor_geometry(actor.monitorIndex);
        return this._geometryKey(geometry);
    }

    _applyPresentationToActor(actor) {
        let presentation = null;
        try {
            presentation = this._desktopPresentation.get(this._actorGeometryKey(actor)) ?? null;
        } catch (_e) {}
        actor.setPresentation(presentation);
    }

    _syncDesktopPresentation(key) {
        for (const actor of this._wallpaperActors) {
            if (actor.role !== Wallpaper.WallpaperRole.Desktop)
                continue;
            try {
                if (this._actorGeometryKey(actor) === key)
                    this._applyPresentationToActor(actor);
            } catch (_e) {}
        }
    }

    _hasLiveWallpaper(backgroundActor) {
        if (!backgroundActor)
            return false;
        try {
            return backgroundActor.get_children().some(
                c => c instanceof Wallpaper.LiveWallpaper && !c._wwDestroyed);
        } catch (_e) {
            return false;
        }
    }

    _attachToBackgroundActor(backgroundActor, role, roundOverviewCorners = null) {
        if (!backgroundActor)
            return null;
        const existing = backgroundActor.get_children?.().find(
            c => c instanceof Wallpaper.LiveWallpaper && !c._wwDestroyed);
        if (existing)
            return existing;
        const roundCorners = roundOverviewCorners ??
            (this._settings?.get_boolean('overview-rounded-corners') ?? false);
        const actor = new Wallpaper.LiveWallpaper(
            backgroundActor, role, this._rendererAvailable, this._rendererLauncher,
            a => this._wallpaperActors.delete(a),
            roundCorners && role === Wallpaper.WallpaperRole.Other);
        this._wallpaperActors.add(actor);
        if (role === Wallpaper.WallpaperRole.Desktop) {
            this._applyPresentationToActor(actor);
        } else if (!this._inSyncAllSurfaces && this._rendererAvailable && this._hasUnsyncedBlurMyShellSurface()) {
            this._scheduleFullSync('other-actor-attached');
        }
        return actor;
    }

    _collectBlurMyShellEntries() {
        const entries = [];
        const seenBgMgrs = new Set();
        const pushEntry = (bgMgr, pipeline = null, blurActor = null, extras = {}) => {
            if (!bgMgr || seenBgMgrs.has(bgMgr))
                return;
            seenBgMgrs.add(bgMgr);
            entries.push({
                bgMgr,
                pipeline: pipeline ?? bgMgr._bms_pipeline ?? null,
                blurActor: blurActor ?? pipeline?.actor ?? bgMgr._bms_pipeline?.actor ?? null,
                capture: extras.capture ?? null,
                views: extras.views ?? null,
                isStaticShared: Boolean(extras.isStaticShared),
            });
        };

        const bms = global.blur_my_shell;
        if (!bms)
            return entries;

        // Blur my Shell v80+ StaticBlur shares monitor backgrounds across panel, dash-to-dock,
        // overview, popups, and appfolders via _shared_backgrounds.backgrounds.
        try {
            for (const shared of bms._shared_backgrounds?.backgrounds?.values?.() ?? []) {
                if (shared?.bgManager) {
                    pushEntry(
                        shared.bgManager,
                        shared.pipeline ?? null,
                        shared.pipeline?.actor ?? null,
                        {
                            capture: shared.capture ?? null,
                            views: shared.views ?? null,
                            isStaticShared: true,
                        }
                    );
                }
            }
        } catch (_e) {}

        for (const panel of bms._panel_blur?.actors_list ?? []) {
            if (panel?.bg_manager) {
                pushEntry(
                    panel.bg_manager,
                    panel.pipeline ?? null,
                    panel.widgets?.background ?? panel.pipeline?.actor ?? null
                );
            }
            const ownPanel = panel?.widgets?.background?.own;
            if (ownPanel?.bgManager) {
                pushEntry(ownPanel.bgManager, ownPanel.pipeline ?? null, ownPanel.actor ?? null, {
                    isStaticShared: true,
                });
            }
            const ovBg = panel?.overview_background;
            if (ovBg?.manager) {
                pushEntry(ovBg.manager, ovBg.added ?? null, ovBg.layer ?? null);
            }
            if (ovBg?.blurred?.own?.bgManager) {
                pushEntry(ovBg.blurred.own.bgManager, ovBg.blurred.own.pipeline ?? null, ovBg.blurred.own.actor ?? null, {
                    isStaticShared: true,
                });
            }
        }
        for (const dash of bms._dash_to_dock_blur?.dashes ?? []) {
            // DockSurface stores bg_manager, pipeline, and background directly on itself
            // (legacy builds/mocks may also use dash.blur).
            const bgMgr = dash?.bg_manager ?? dash?.blur?.bg_manager ?? null;
            if (bgMgr) {
                pushEntry(
                    bgMgr,
                    dash?.pipeline ?? dash?.blur?.pipeline ?? null,
                    dash?.background ?? dash?.pipeline?.actor ?? dash?.blur?.background ?? null
                );
            }
            const ownDash = dash?.background?.own;
            if (ownDash?.bgManager) {
                pushEntry(ownDash.bgManager, ownDash.pipeline ?? null, ownDash.actor ?? null, {
                    isStaticShared: true,
                });
            }
        }
        try {
            for (const surface of bms._popup?.surfaces?.values?.() ?? []) {
                const sa = surface?.static_actor;
                if (sa?.bg_manager) {
                    pushEntry(
                        sa.bg_manager,
                        sa.pipeline ?? surface?.pipeline ?? null,
                        sa.blur_actor ?? sa.pipeline?.actor ?? null
                    );
                }
                const ownPopup = sa?.blur_actor?.own;
                if (ownPopup?.bgManager) {
                    pushEntry(ownPopup.bgManager, ownPopup.pipeline ?? null, ownPopup.actor ?? null, {
                        isStaticShared: true,
                    });
                }
            }
        } catch (_e) {}
        for (const key of [
            '_overview_blur',
            '_lockscreen_blur',
            '_window_list_blur',
            '_screenshot_blur',
            '_applications_blur',
        ]) {
            const comp = bms[key];
            if (!comp)
                continue;
            if (comp.bg_manager) {
                pushEntry(comp.bg_manager, comp.pipeline ?? null, comp.pipeline?.actor ?? null);
            }
            for (const mgr of comp.background_managers ?? []) {
                if (mgr)
                    pushEntry(mgr, mgr._bms_pipeline ?? null, mgr._bms_pipeline?.actor ?? null);
            }
            for (const group of [comp.overview_background_group, comp.animation_background_group]) {
                try {
                    for (const child of group?.get_children?.() ?? []) {
                        if (child?.own?.bgManager) {
                            pushEntry(child.own.bgManager, child.own.pipeline ?? null, child.own.actor ?? null, {
                                isStaticShared: true,
                            });
                        }
                    }
                } catch (_e) {}
            }
        }
        return entries;
    }

    _collectBlurMyShellManagers() {
        return this._collectBlurMyShellEntries().map(e => e.bgMgr);
    }

    _hasHeavyBlurEffect(entry) {
        const pActor = entry?.pipeline?.actor ?? entry?.blurActor ?? null;
        const effects = [
            ...(entry?.pipeline?.effects ?? []),
            ...(pActor?.get_effects?.() ?? []),
        ];
        return effects.some(e =>
            e?._bms_effect_type === 'dual_kawase_blur' ||
            e?._bms_effect_type === 'refraction'
        );
    }

    _invalidateBmsPipelineEffects(pipeline, blurActor, forceRepaint = false, capture = null, views = null) {
        const actors = new Set([pipeline?.actor, blurActor, capture?.get_actor?.()].filter(Boolean));
        const effects = new Set([
            ...(pipeline?.effects ?? []),
            ...[...actors].flatMap(a => a?.get_effects?.() ?? []),
        ]);
        for (const eff of effects) {
            try {
                if ('blurValid' in eff)
                    eff.blurValid = false;
                if ('sourceValid' in eff)
                    eff.sourceValid = false;
                if (forceRepaint)
                    eff.queue_repaint?.();
            } catch (_e) {}
        }
        if (capture) {
            try {
                capture.valid = false;
                if (forceRepaint)
                    capture.queue_repaint?.();
            } catch (_e) {}
        }
        if (forceRepaint) {
            for (const a of actors) {
                try { a.queue_redraw?.(); } catch (_e) {}
            }
            if (views) {
                for (const v of views) {
                    try {
                        if (v?.mapped)
                            v.queue_redraw?.();
                    } catch (_e) {}
                }
            }
        }
    }

    _stopBmsLiveTimer() {
        if (this._bmsLiveTimerId) {
            GLib.source_remove(this._bmsLiveTimerId);
            this._bmsLiveTimerId = 0;
        }
    }

    _ensureBmsLiveTimer() {
        if (this._bmsLiveTimerId || !this._rendererAvailable || Main.sessionMode?.isLocked)
            return;
        const entries = this._collectBlurMyShellEntries();
        const hasVisibleStaticOrHeavy = entries.some(entry => {
            const bgActor = entry.bgMgr?.backgroundActor;
            if (!bgActor || !this._hasHealthyLiveWallpaper(bgActor))
                return false;
            if (entry.capture)
                return [...(entry.views ?? [])].some(v => v?.mapped);
            return this._hasHeavyBlurEffect(entry) && (entry.blurActor?.mapped ?? true);
        });
        if (!hasVisibleStaticOrHeavy)
            return;

        const hasHeavy = entries.some(e => this._hasHeavyBlurEffect(e));
        const intervalMs = hasHeavy ? 220 : 120;
        this._bmsLiveTimerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT_IDLE, intervalMs, () => {
            if (!this._rendererAvailable || Main.sessionMode?.isLocked) {
                this._bmsLiveTimerId = 0;
                return GLib.SOURCE_REMOVE;
            }
            // Skip recapture during Overview open/close/app-grid scroll transitions to preserve 60+ FPS animations.
            const overviewTransitioning = Boolean(
                Main.overview?._animationInProgress ||
                Main.overview?._overview?.controls?._stateAdjustment?.get_transitions?.()?.length
            );
            if (overviewTransitioning)
                return GLib.SOURCE_CONTINUE;

            let anyActive = false;
            for (const entry of this._collectBlurMyShellEntries()) {
                const bgActor = entry.bgMgr?.backgroundActor;
                if (!bgActor || !this._hasHealthyLiveWallpaper(bgActor))
                    continue;
                if (entry.capture) {
                    const anyMapped = [...(entry.views ?? [])].some(v => v?.mapped);
                    if (!anyMapped)
                        continue;
                    anyActive = true;
                    this._invalidateBmsPipelineEffects(
                        entry.pipeline, entry.blurActor, true, entry.capture, entry.views);
                } else if (this._hasHeavyBlurEffect(entry)) {
                    const pActor = entry.pipeline?.actor ?? entry.blurActor ?? null;
                    if (pActor && !pActor.mapped)
                        continue;
                    anyActive = true;
                    this._invalidateBmsPipelineEffects(entry.pipeline, pActor, true);
                }
            }
            if (!anyActive) {
                this._bmsLiveTimerId = 0;
                return GLib.SOURCE_REMOVE;
            }
            return GLib.SOURCE_CONTINUE;
        });
    }

    _syncBlurMyShellCache(allowLive) {
        for (const entry of this._collectBlurMyShellEntries()) {
            const bgActor = entry.bgMgr?.backgroundActor ?? null;
            const pActor = entry.pipeline?.actor ?? entry.blurActor ?? null;
            const wantLive = Boolean(allowLive && bgActor && this._hasHealthyLiveWallpaper(bgActor));
            if (pActor) {
                const heavy = this._hasHeavyBlurEffect(entry);
                const wasLive = Boolean(pActor._bms_live_input);
                // Avoid setting _bms_live_input=true on DualKawaseBlurEffect, which forces 8+ offscreen
                // GPU passes on every cursor move/scroll frame; refresh it via the throttled timer instead.
                const desiredLiveFlag = (wantLive && !heavy && !entry.capture);
                pActor._bms_live_input = desiredLiveFlag;
                if (wantLive || desiredLiveFlag !== wasLive || !wantLive) {
                    this._invalidateBmsPipelineEffects(
                        entry.pipeline, pActor, true, entry.capture, entry.views);
                }
            } else if (entry.capture) {
                this._invalidateBmsPipelineEffects(
                    entry.pipeline, entry.blurActor, true, entry.capture, entry.views);
            }
        }
        if (allowLive)
            this._ensureBmsLiveTimer();
        else
            this._stopBmsLiveTimer();
    }

    _bindBmsDashSignals() {
        const dashBlur = global.blur_my_shell?._dash_to_dock_blur;
        if (!dashBlur || dashBlur === this._bmsDashObj || typeof dashBlur.connect !== 'function')
            return;
        for (const id of this._bmsDashUpdateIds || []) {
            try { this._bmsDashObj?.disconnect(id); } catch (_e) {}
        }
        this._bmsDashUpdateIds = [];
        this._bmsDashObj = dashBlur;
        for (const sig of ['override-style', 'update-size', 'show']) {
            try {
                this._bmsDashUpdateIds.push(dashBlur.connect(sig, () => {
                    if (this._hasUnsyncedBlurMyShellSurface())
                        this._scheduleFullSync(`bms-dash-${sig}`);
                }));
            } catch (_e) {}
        }
    }

    _hasHealthyLiveWallpaper(bgActor) {
        if (!bgActor)
            return false;
        try {
            const lw = bgActor.get_children().find(
                c => c instanceof Wallpaper.LiveWallpaper && !c._wwDestroyed);
            if (!lw)
                return false;
            if (this._rendererAvailable && (!lw._cloneActor || !lw._isSourceValid()))
                return false;
            return true;
        } catch (_e) {
            return false;
        }
    }

    _hasUnsyncedBlurMyShellSurface() {
        return this._collectBlurMyShellEntries().some(entry => {
            const bgActor = entry.bgMgr?.backgroundActor;
            if (!bgActor)
                return false;
            if (!this._hasHealthyLiveWallpaper(bgActor))
                return true;
            if (this._rendererAvailable) {
                const pActor = entry.pipeline?.actor ?? entry.blurActor ?? null;
                if (entry.capture) {
                    if (entry.capture.valid === false)
                        return false;
                } else if (pActor && !this._hasHeavyBlurEffect(entry) && !pActor._bms_live_input) {
                    return true;
                }
            }
            return false;
        });
    }

    _scheduleFullSync(reason = 'unknown') {
        this._dumpSurfaceDiagnostics(`schedule:${reason}`);
        if (this._desktopAudio) {
            try { this._desktopAudio.disable(); } catch (_e) {}
            this._desktopAudio = null;
        }
        if (this._syncIdleId) {
            GLib.source_remove(this._syncIdleId);
            this._syncIdleId = 0;
        }
        if (this._bmsLiveTimerId) {
            GLib.source_remove(this._bmsLiveTimerId);
            this._bmsLiveTimerId = 0;
        }
        if (this._uiGroupSyncTimerId) {
            GLib.source_remove(this._uiGroupSyncTimerId);
            this._uiGroupSyncTimerId = 0;
        }
        this._syncIdleId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 120, () => {
            this._syncIdleId = 0;
            this._syncAllSurfaces(reason);
            return GLib.SOURCE_REMOVE;
        });
    }

    _inspectBgManager(bgMgr, pipeline = null) {
        if (!bgMgr)
            return null;
        const a = bgMgr.backgroundActor ?? null;
        const lw = a?.get_children?.().find(c => c instanceof Wallpaper.LiveWallpaper) ?? null;
        const clone = lw?._cloneActor ?? null;
        const pActor = pipeline?.actor ?? null;
        const rawEffects = (pActor?.get_effects?.()?.length ? pActor.get_effects() : (pipeline?.effects ?? []));
        const effects = rawEffects.map(e => ({
            name: e?.constructor?.name ?? null,
            type: e?._bms_effect_type ?? null,
            blurValid: e?.blurValid ?? null,
            sourceValid: e?.sourceValid ?? null,
            w: e?.width ?? null,
            h: e?.height ?? null,
        }));
        return {
            hasBgActor: Boolean(a),
            actorW: a?.width ?? null,
            actorH: a?.height ?? null,
            mapped: a?.mapped ?? null,
            visible: a?.visible ?? null,
            opacity: a?.opacity ?? null,
            brightness: a?.content?.brightness ?? null,
            vignette: a?.content?.vignette ?? null,
            lwCount: a?.get_children?.().filter(c => c instanceof Wallpaper.LiveWallpaper).length ?? 0,
            lwDestroyed: lw?._wwDestroyed ?? null,
            lwOpacity: lw?.opacity ?? null,
            clonePresent: Boolean(clone),
            cloneOpacity: clone?.opacity ?? null,
            cloneScale: clone ? [clone.scale_x, clone.scale_y] : null,
            cloneSourceTitle: clone?.source?.meta_window?.title?.slice(0, 64) ?? null,
            cloneSourceValid: lw ? Boolean(lw._isSourceValid?.()) : false,
            pipelineActor: pActor ? {
                name: pActor.name ?? null,
                w: pActor.width,
                h: pActor.height,
                mapped: pActor.mapped,
                visible: pActor.visible,
                liveInput: Boolean(pActor._bms_live_input),
                effects,
            } : null,
        };
    }

    _dumpSurfaceDiagnostics(reason) {
        const diagPath = GLib.getenv('WALLEX_DIAG_FILE');
        if (!diagPath && GLib.getenv('WALLEX_TRACE') !== '1')
            return;
        try {
            const bms = global.blur_my_shell;
            const dashes = (bms?._dash_to_dock_blur?.dashes ?? []).map((d, i) => ({
                idx: i,
                keys: Object.keys(d ?? {}),
                hasBlurProp: Boolean(d?.blur),
                hasDirectBgMgr: Boolean(d?.bg_manager),
                monitorIdx: d?.current_monitor_index ?? null,
                mgrViaBlurProp: this._inspectBgManager(d?.blur?.bg_manager, d?.blur?.pipeline),
                mgrDirect: this._inspectBgManager(d?.bg_manager, d?.pipeline),
                bgGroupSize: d?.background_group ? [d.background_group.width, d.background_group.height, d.background_group.visible] : null,
            }));
            const panels = (bms?._panel_blur?.actors_list ?? []).map((p, i) => ({
                idx: i,
                staticBlur: Boolean(p?.static_blur),
                mgr: this._inspectBgManager(p?.bg_manager, p?.pipeline),
            }));
            const desktop = (Main.layoutManager?._bgManagers ?? []).map((m, i) => ({
                idx: i,
                mgr: this._inspectBgManager(m, null),
            }));
            const snap = {
                ts: Date.now(),
                reason,
                mode: Main.sessionMode?.currentMode ?? null,
                locked: Main.sessionMode?.isLocked ?? null,
                rendererAvailable: this._rendererAvailable,
                wallpaperActorsSize: this._wallpaperActors?.size ?? 0,
                bmsPresent: Boolean(bms),
                pendingDocks: bms?._dash_to_dock_blur?.pending_docks?.size ?? null,
                dashes,
                panels,
                desktop,
            };
            const line = `[waywallen-diag] ${JSON.stringify(snap)}\n`;
            log(line.trim());
            if (diagPath) {
                const file = Gio.File.new_for_path(diagPath);
                const stream = file.append_to(Gio.FileCreateFlags.NONE, null);
                stream.write_all(line, null);
                stream.close(null);
            }
        } catch (e) {
            log(`[waywallen-diag] error: ${e}`);
        }
    }

    _syncAllSurfaces(reason = 'unknown') {
        if (Main.sessionMode?.isLocked || this._inSyncAllSurfaces)
            return;
        this._inSyncAllSurfaces = true;
        try {
            // 1. Prune obsolete desktop LiveWallpaper actors whose Meta.BackgroundActor is no longer active
            const activeDesktopActors = new Set(
                (Main.layoutManager?._bgManagers ?? [])
                    .map(m => m?.backgroundActor)
                    .filter(Boolean));
            for (const actor of [...this._wallpaperActors]) {
                if (actor.role === Wallpaper.WallpaperRole.Desktop &&
                    actor._backgroundActor &&
                    activeDesktopActors.size > 0 &&
                    !activeDesktopActors.has(actor._backgroundActor)) {
                    try { actor.destroy(); } catch (_e) {}
                }
            }

            // 2. Ensure every active desktop BackgroundManager has a healthy LiveWallpaper
            for (const bgMgr of Main.layoutManager?._bgManagers ?? []) {
                const bgActor = bgMgr?.backgroundActor;
                if (!bgActor)
                    continue;
                if (!this._hasLiveWallpaper(bgActor)) {
                    bgMgr.waywallenActor = this._attachToBackgroundActor(
                        bgActor, Wallpaper.WallpaperRole.Desktop);
                }
            }

            // 3. Ensure every Blur my Shell surface (panel, dock, notification/quickSettings popups, etc.)
            //    has a LiveWallpaper attached even if created before Waywallen enabled or after login restore.
            //    When a manager was created without our hook, _updateBackgroundActor() recreates the actor
            //    through our override so Blur my Shell's Pipeline child-added & clone layout refresh cleanly.
            this._bindBmsDashSignals();
            for (const entry of this._collectBlurMyShellEntries()) {
                const bgMgr = entry.bgMgr;
                const bgActor = bgMgr?.backgroundActor;
                if (!bgActor || this._hasHealthyLiveWallpaper(bgActor))
                    continue;
                if (typeof bgMgr._updateBackgroundActor === 'function') {
                    try { bgMgr._updateBackgroundActor(); } catch (_e) {}
                }
                const refreshed = bgMgr?.backgroundActor;
                if (refreshed && !this._hasLiveWallpaper(refreshed)) {
                    bgMgr.waywallenActor = this._attachToBackgroundActor(
                        refreshed, Wallpaper.WallpaperRole.Other);
                }
                this._invalidateBmsPipelineEffects(
                    entry.pipeline, entry.blurActor, true, entry.capture, entry.views);
            }

            // 4. Synchronize renderer state / replace stale clones on every tracked LiveWallpaper
            for (const actor of [...this._wallpaperActors]) {
                try {
                    actor.syncRendererState(this._rendererAvailable, this._rendererLauncher);
                } catch (_e) {}
            }

            // 5. Mark Blur my Shell static-blur pipeline actors live-driven & invalidate cached static blur
            //    textures (DualKawaseBlurEffect.blurValid / ShaderEffect.sourceValid) so dock/panel/popups
            //    blur the live wallpaper immediately after login without requiring lock/unlock.
            this._syncBlurMyShellCache(this._rendererAvailable);

            if (this._rendererAvailable) {
                try { this._syncOverviewBackdrop(); } catch (_e) {}
            }
            this._dumpSurfaceDiagnostics(`post-sync:${reason}`);
        } finally {
            this._inSyncAllSurfaces = false;
        }
    }

    _reloadBackgrounds() {
        Main.layoutManager._updateBackgrounds()?.catch(e =>
            logError(e, '[waywallen] Failed to reload desktop backgrounds'));
        for (const bgMgr of this._collectBlurMyShellManagers()) {
            try {
                if (bgMgr?.backgroundActor && bgMgr._updateBackgroundActor)
                    bgMgr._updateBackgroundActor();
            } catch (e) {
                console.warn(`[waywallen] Failed to reload Blur my Shell background: ${e}`);
            }
        }
        if (Main.screenShield?._dialog?._updateBackgrounds)
            Main.screenShield._dialog._updateBackgrounds();
        try {
            Main.overview._overview._controls
                ._workspacesDisplay._updateWorkspacesViews();
        } catch (_e) {
            // Other extensions may have already torn down workspace views.
        }
    }
}
