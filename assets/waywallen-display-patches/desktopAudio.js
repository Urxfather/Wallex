import GLib from 'gi://GLib';
import Gio from 'gi://Gio';

const DAEMON_BUS_NAME = 'org.waywallen.waywallen.Daemon';
const DAEMON_OBJ_PATH = '/org/waywallen/waywallen/Daemon';
const DAEMON_IFACE = 'org.waywallen.waywallen.Daemon1';
const DBUS_PROPS_IFACE = 'org.freedesktop.DBus.Properties';
const POLICY_FILENAME = 'live_audio_policy.json';
const DESKTOP_AUDIO_FILENAME = 'live_desktop_audio.json';

// Window types from Mutter Meta.WindowType that represent covering application/dialog windows
// rather than desktop/dock/chrome/notification surfaces.
const DEFAULT_META_TYPES = {
    NORMAL: 0,
    DESKTOP: 1,
    DOCK: 2,
    DIALOG: 3,
    MODAL_DIALOG: 4,
    TOOLBAR: 5,
    MENU: 6,
    UTILITY: 7,
    SPLASHSCREEN: 8,
    DROPDOWN_MENU: 9,
    POPUP_MENU: 10,
    TOOLTIP: 11,
    NOTIFICATION: 12,
    COMBO: 13,
    DND: 14,
    OVERRIDE_OTHER: 15,
};

function getWindowTypes(metaModule) {
    const wt = metaModule?.WindowType;
    if (!wt)
        return DEFAULT_META_TYPES;
    return {
        NORMAL: wt.NORMAL ?? 0,
        DESKTOP: wt.DESKTOP ?? 1,
        DOCK: wt.DOCK ?? 2,
        DIALOG: wt.DIALOG ?? 3,
        MODAL_DIALOG: wt.MODAL_DIALOG ?? 4,
        TOOLBAR: wt.TOOLBAR ?? 5,
        MENU: wt.MENU ?? 6,
        UTILITY: wt.UTILITY ?? 7,
        SPLASHSCREEN: wt.SPLASHSCREEN ?? 8,
        DROPDOWN_MENU: wt.DROPDOWN_MENU ?? 9,
        POPUP_MENU: wt.POPUP_MENU ?? 10,
        TOOLTIP: wt.TOOLTIP ?? 11,
        NOTIFICATION: wt.NOTIFICATION ?? 12,
        COMBO: wt.COMBO ?? 13,
        DND: wt.DND ?? 14,
        OVERRIDE_OTHER: wt.OVERRIDE_OTHER ?? 15,
    };
}

/**
 * Determines whether `win` is an actual visible application/dialog/transient window covering
 * the GNOME desktop on the active workspace.
 */
export function isCoveringApplicationWindow(win, isRendererFn = null, metaModule = null) {
    if (!win)
        return false;
    try {
        if (isRendererFn?.(win))
            return false;
    } catch (_e) {}

    if (win.minimized)
        return false;
    if (typeof win.is_hidden === 'function' && win.is_hidden())
        return false;
    if (typeof win.showing_on_its_workspace === 'function' && !win.showing_on_its_workspace())
        return false;

    const types = getWindowTypes(metaModule);
    const wtype = typeof win.get_window_type === 'function'
        ? win.get_window_type()
        : types.NORMAL;

    // Explicit shell chrome / non-covering overlay types never pause desktop audio as "windows"
    // (lock screen, panels, menus, tooltips, notifications are checked via dedicated signals).
    if (
        wtype === types.DESKTOP ||
        wtype === types.DOCK ||
        wtype === types.TOOLBAR ||
        wtype === types.MENU ||
        wtype === types.SPLASHSCREEN ||
        wtype === types.DROPDOWN_MENU ||
        wtype === types.POPUP_MENU ||
        wtype === types.TOOLTIP ||
        wtype === types.NOTIFICATION ||
        wtype === types.COMBO ||
        wtype === types.DND ||
        wtype === types.OVERRIDE_OTHER
    ) {
        return false;
    }

    if (
        wtype === types.NORMAL ||
        wtype === types.DIALOG ||
        wtype === types.MODAL_DIALOG ||
        wtype === types.UTILITY
    ) {
        return true;
    }

    if (typeof win.is_fullscreen === 'function' && win.is_fullscreen())
        return true;
    if (typeof win.get_transient_for === 'function' && win.get_transient_for())
        return true;

    return false;
}

/**
 * Captures the instantaneous GNOME Shell desktop visibility state across workspaces, monitors,
 * Overview/App Grid, modal switchers (Alt+Tab), screen shield / session mode, panel menus, and banners.
 */
export function collectDesktopVisibilitySnapshot(env = {}) {
    const main = env.main ?? null;
    const globalObj = env.global ?? null;
    const display = env.display ?? globalObj?.display ?? null;
    const workspaceManager = env.workspaceManager ?? globalObj?.workspace_manager ?? null;
    const sessionMode = env.sessionMode ?? main?.sessionMode ?? null;
    const screenShield = env.screenShield ?? main?.screenShield ?? null;
    const metaModule = env.meta ?? null;
    const isRenderer = env.isRenderer ?? null;

    const mode = sessionMode?.currentMode;
    const nonUserSession = typeof mode === 'string' && mode.length > 0 && mode !== 'user';
    const sessionLocked = Boolean(
        sessionMode?.isLocked ||
        screenShield?.locked ||
        nonUserSession
    );

    const overviewVisible = Boolean(
        main?.overview?.visible ||
        main?.overview?.visibleTarget
    );

    const modalCount = Number(main?.modalCount ?? 0);
    const activePanelMenu = Boolean(main?.panel?.menuManager?.activeMenu);
    const modalActive = modalCount > 0 || activePanelMenu;

    const notificationActive = Boolean(
        env.activeNotificationBanner ||
        main?.messageTray?._banner ||
        ((main?.messageTray?._bannerBin?.get_n_children?.() ?? 0) > 0)
    );

    let coveringWindowCount = 0;
    let fullscreenWindowCount = 0;
    const activeWs = typeof workspaceManager?.get_active_workspace === 'function'
        ? workspaceManager.get_active_workspace()
        : null;
    const wsWindows = typeof activeWs?.list_windows === 'function'
        ? (activeWs.list_windows() ?? [])
        : [];

    for (const win of wsWindows) {
        if (!isCoveringApplicationWindow(win, isRenderer, metaModule))
            continue;
        coveringWindowCount += 1;
        if (typeof win.is_fullscreen === 'function' && win.is_fullscreen())
            fullscreenWindowCount += 1;
    }

    if (display && typeof display.get_n_monitors === 'function' &&
        typeof display.get_monitor_in_fullscreen === 'function') {
        const nMonitors = Number(display.get_n_monitors() ?? 0);
        for (let m = 0; m < nMonitors; m++) {
            if (display.get_monitor_in_fullscreen(m))
                fullscreenWindowCount += 1;
        }
    }

    const hasCoveringWindow = coveringWindowCount > 0 || fullscreenWindowCount > 0;
    const desktopVisible =
        !sessionLocked &&
        !overviewVisible &&
        !modalActive &&
        !notificationActive &&
        !hasCoveringWindow;

    return {
        desktopVisible,
        sessionLocked,
        overviewVisible,
        modalActive,
        notificationActive,
        hasCoveringWindow,
        coveringWindowCount,
        fullscreenWindowCount,
    };
}

/**
 * Pure gating function combining Wallex user policy, system sink mute, and desktop visibility.
 */
export function evaluateDesktopAudio({ policy, snapshot, systemMuted = false }) {
    if (!policy || !policy.active) {
        return { active: false, shouldMute: true, reason: 'inactive' };
    }
    if (!policy.allowAutoAudio) {
        return { active: true, shouldMute: true, reason: 'user-or-admin-audio-disabled' };
    }
    if (systemMuted) {
        return { active: true, shouldMute: true, reason: 'system-audio-muted' };
    }
    if (policy.desktopOnlyAudio === false) {
        return { active: true, shouldMute: false, reason: 'desktop-only-disabled' };
    }
    if (!snapshot) {
        return { active: true, shouldMute: true, reason: 'no-snapshot' };
    }
    if (snapshot.sessionLocked) {
        return { active: true, shouldMute: true, reason: 'lock-or-login-screen' };
    }
    if (snapshot.overviewVisible) {
        return { active: true, shouldMute: true, reason: 'overview-or-app-grid' };
    }
    if (snapshot.modalActive) {
        return { active: true, shouldMute: true, reason: 'switcher-or-shell-modal' };
    }
    if (snapshot.notificationActive) {
        return { active: true, shouldMute: true, reason: 'notification-banner' };
    }
    if (snapshot.hasCoveringWindow) {
        return { active: true, shouldMute: true, reason: 'application-window-covering' };
    }
    return { active: true, shouldMute: false, reason: 'gnome-desktop-visible' };
}

export function defaultPolicyCacheDir() {
    return GLib.build_filenamev([GLib.get_user_cache_dir(), 'wallex']);
}

export function flatpakPolicyCacheDir() {
    return GLib.build_filenamev([GLib.get_home_dir(), '.var', 'app', 'io.wallex.Desktop', 'cache', 'wallex']);
}

export function parsePolicyJson(rawText) {
    if (!rawText || typeof rawText !== 'string')
        return { active: false, allowAutoAudio: false, desktopOnlyAudio: true };
    try {
        const parsed = JSON.parse(rawText);
        if (!parsed || typeof parsed !== 'object')
            return { active: false, allowAutoAudio: false, desktopOnlyAudio: true };
        return {
            active: Boolean(parsed.active),
            wallpaperId: typeof parsed.wallpaperId === 'string' ? parsed.wallpaperId : '',
            allowAutoAudio: Boolean(parsed.allowAutoAudio),
            hasAudio: Boolean(parsed.hasAudio),
            audioAllowed: Boolean(parsed.audioAllowed),
            userMuted: Boolean(parsed.userMuted),
            desktopOnlyAudio: parsed.desktopOnlyAudio !== false,
            backend: typeof parsed.backend === 'string' ? parsed.backend : 'waywallen',
            updatedAt: Number(parsed.updatedAt ?? 0),
        };
    } catch (_e) {
        return { active: false, allowAutoAudio: false, desktopOnlyAudio: true };
    }
}

export class DesktopAudioController {
    constructor(options = {}) {
        this._env = options.env ?? {};
        this._cacheDir = options.cacheDir ?? defaultPolicyCacheDir();
        this._extraCacheDirs = options.cacheDir ? [] : [flatpakPolicyCacheDir()];
        this._policyPath = GLib.build_filenamev([this._cacheDir, POLICY_FILENAME]);
        this._desktopAudioPath = GLib.build_filenamev([this._cacheDir, DESKTOP_AUDIO_FILENAME]);
        this._dbus = options.dbus ?? Gio.DBus.session ?? null;
        this._getMixerControl = options.getMixerControl ?? null;
        this._timeoutAdd = options.timeoutAdd ?? ((ms, fn) => GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, fn));
        this._sourceRemove = options.sourceRemove ?? (id => GLib.source_remove(id));
        this._onMuteCommand = options.onMuteCommand ?? null;

        this._enabled = false;
        this._signals = [];
        this._windowSignals = new Map();
        this._dirMonitors = [];
        this._mixerControl = null;
        this._mixerSignalId = 0;
        this._sink = null;
        this._sinkSignalId = 0;
        this._dbusPropsSubId = 0;
        this._evalTimerId = 0;
        this._policy = { active: false, allowAutoAudio: false, desktopOnlyAudio: true, backend: 'waywallen' };
        this._lastAppliedMute = null;
        this._lastWallpaperKey = '';
        this._lastDecisionReason = '';
    }

    enable() {
        if (this._enabled)
            return;
        this._enabled = true;
        this._loadPolicyFromDisk();
        this._setupPolicyWatcher();
        this._setupShellSignals();
        this._setupMixerMonitor();
        this._setupDaemonDbusWatcher();
        this._scheduleEvaluate('enable', 10, true);
    }

    disable() {
        this._enabled = false;
        if (this._evalTimerId) {
            try { this._sourceRemove(this._evalTimerId); } catch (_e) {}
            this._evalTimerId = 0;
        }
        for (const entry of this._dirMonitors) {
            try { entry.mon?.disconnect(entry.id); } catch (_e) {}
            try { entry.mon?.cancel?.(); } catch (_e) {}
        }
        this._dirMonitors = [];

        if (this._dbusPropsSubId && this._dbus?.signal_unsubscribe) {
            try { this._dbus.signal_unsubscribe(this._dbusPropsSubId); } catch (_e) {}
        }
        this._dbusPropsSubId = 0;

        this._disconnectSink();
        if (this._mixerControl && this._mixerSignalId) {
            try { this._mixerControl.disconnect(this._mixerSignalId); } catch (_e) {}
        }
        this._mixerControl = null;
        this._mixerSignalId = 0;

        for (const [win, sigId] of this._windowSignals.entries()) {
            try { win?.disconnect?.(sigId); } catch (_e) {}
        }
        this._windowSignals.clear();

        for (const entry of this._signals) {
            try { entry.obj?.disconnect?.(entry.id); } catch (_e) {}
        }
        this._signals = [];
        this._lastAppliedMute = null;
        this._lastWallpaperKey = '';
        this._lastDecisionReason = '';
    }

    _connect(obj, signalName, handler) {
        if (!obj || typeof obj.connect !== 'function')
            return 0;
        try {
            const id = obj.connect(signalName, handler);
            if (id)
                this._signals.push({ obj, id });
            return id;
        } catch (_e) {
            return 0;
        }
    }

    _setupShellSignals() {
        const main = this._env.main ?? null;
        const globalObj = this._env.global ?? null;
        const wm = globalObj?.window_manager ?? null;
        const display = this._env.display ?? globalObj?.display ?? null;
        const wsm = this._env.workspaceManager ?? globalObj?.workspace_manager ?? null;
        const sessionMode = this._env.sessionMode ?? main?.sessionMode ?? null;
        const screenShield = this._env.screenShield ?? main?.screenShield ?? null;
        const stage = globalObj?.stage ?? null;

        this._connect(wm, 'minimize', () => this._scheduleEvaluate('wm-minimize'));
        this._connect(wm, 'unminimize', () => this._scheduleEvaluate('wm-unminimize', 10));
        this._connect(wm, 'map', () => this._scheduleEvaluate('wm-map', 10));
        this._connect(wm, 'destroy', () => this._scheduleEvaluate('wm-destroy'));
        this._connect(wm, 'size-change', () => this._scheduleEvaluate('wm-size-change', 15));

        this._connect(display, 'notify::focus-window', () => this._scheduleEvaluate('focus-window', 15));
        this._connect(display, 'window-entered-monitor', () => this._scheduleEvaluate('window-entered-monitor', 15));
        this._connect(display, 'window-left-monitor', () => this._scheduleEvaluate('window-left-monitor'));
        this._connect(display, 'in-fullscreen-changed', () => this._scheduleEvaluate('fullscreen-changed', 10));
        this._connect(display, 'window-created', (_d, win) => {
            this._trackWindowSignals(win);
            this._scheduleEvaluate('window-created', 15);
        });

        this._connect(wsm, 'active-workspace-changed', () => this._scheduleEvaluate('workspace-changed', 20));
        this._connect(wsm, 'showing-desktop-changed', () => this._scheduleEvaluate('showing-desktop-changed', 15));

        this._connect(main?.overview, 'showing', () => this._scheduleEvaluate('overview-showing', 5));
        this._connect(main?.overview, 'shown', () => this._scheduleEvaluate('overview-shown', 5));
        this._connect(main?.overview, 'hiding', () => this._scheduleEvaluate('overview-hiding'));
        this._connect(main?.overview, 'hidden', () => this._scheduleEvaluate('overview-hidden'));

        this._connect(main?.layoutManager, 'monitors-changed', () => this._scheduleEvaluate('monitors-changed'));
        this._connect(sessionMode, 'updated', () => this._scheduleEvaluate('session-mode', 5));
        this._connect(screenShield, 'locked-changed', () => this._scheduleEvaluate('screen-shield-locked', 5));

        // Covers Alt+Tab switcher popups, workspace switchers, and modal grabs pushed via Main.pushModal
        this._connect(stage, 'notify::key-focus', () => this._scheduleEvaluate('stage-key-focus', 15));

        // Covers popup notification banners
        const bannerBin = main?.messageTray?._bannerBin;
        this._connect(bannerBin, 'child-added', () => this._scheduleEvaluate('notification-shown', 5));
        this._connect(bannerBin, 'child-removed', () => this._scheduleEvaluate('notification-dismissed'));

        // Covers top panel Quick Settings / Calendar & Notification drawer menus
        const statusArea = main?.panel?.statusArea;
        if (statusArea && typeof statusArea === 'object') {
            for (const indicator of Object.values(statusArea)) {
                if (indicator?.menu)
                    this._connect(indicator.menu, 'open-state-changed', () => this._scheduleEvaluate('panel-menu', 10));
            }
        }
    }

    _trackWindowSignals(win) {
        if (!win || this._windowSignals.has(win) || typeof win.connect !== 'function')
            return;
        try {
            const id = win.connect('unmanaged', () => {
                const sig = this._windowSignals.get(win);
                if (sig) {
                    try { win.disconnect(sig); } catch (_e) {}
                    this._windowSignals.delete(win);
                }
                this._scheduleEvaluate('window-unmanaged');
            });
            if (id)
                this._windowSignals.set(win, id);
        } catch (_e) {}
    }

    _setupPolicyWatcher() {
        const dirs = [this._cacheDir, ...this._extraCacheDirs];
        for (const dir of dirs) {
            try {
                if (dir === this._cacheDir)
                    GLib.mkdir_with_parents(dir, 0o755);
                else if (!GLib.file_test(dir, GLib.FileTest.IS_DIR))
                    continue;
                const dirFile = Gio.File.new_for_path(dir);
                const mon = dirFile.monitor_directory(Gio.FileMonitorFlags.NONE, null);
                const id = mon.connect('changed', (_mon, file, _other, _eventType) => {
                    const base = file?.get_basename?.();
                    if (base && base !== POLICY_FILENAME)
                        return;
                    const prevKey = `${this._policy.wallpaperId}:${this._policy.updatedAt}`;
                    this._loadPolicyFromDisk();
                    const nextKey = `${this._policy.wallpaperId}:${this._policy.updatedAt}`;
                    this._scheduleEvaluate('policy-file-changed', 10, prevKey !== nextKey);
                });
                this._dirMonitors.push({ mon, id });
            } catch (e) {
                console.warn(`[wallex-audio] Failed watching audio policy dir ${dir}: ${e}`);
            }
        }
    }

    _setupMixerMonitor() {
        if (typeof this._getMixerControl !== 'function')
            return;
        try {
            const ctrl = this._getMixerControl();
            if (!ctrl)
                return;
            this._mixerControl = ctrl;
            if (typeof ctrl.connect === 'function') {
                this._mixerSignalId = ctrl.connect('default-sink-changed', () => {
                    this._bindDefaultSink();
                    this._scheduleEvaluate('default-sink-changed', 10);
                });
            }
            this._bindDefaultSink();
        } catch (e) {
            console.warn(`[wallex-audio] Volume mixer monitor unavailable: ${e}`);
        }
    }

    _disconnectSink() {
        if (this._sink && this._sinkSignalId) {
            try { this._sink.disconnect(this._sinkSignalId); } catch (_e) {}
        }
        this._sink = null;
        this._sinkSignalId = 0;
    }

    _bindDefaultSink() {
        this._disconnectSink();
        const sink = this._mixerControl?.get_default_sink?.() ?? null;
        if (!sink)
            return;
        this._sink = sink;
        if (typeof sink.connect === 'function') {
            this._sinkSignalId = sink.connect('notify::is-muted', () => {
                this._scheduleEvaluate('sink-mute-changed', 10);
            });
        }
    }

    _setupDaemonDbusWatcher() {
        if (!this._dbus?.signal_subscribe)
            return;
        try {
            this._dbusPropsSubId = this._dbus.signal_subscribe(
                DAEMON_BUS_NAME,
                DBUS_PROPS_IFACE,
                'PropertiesChanged',
                DAEMON_OBJ_PATH,
                null,
                Gio.DBusSignalFlags.NONE,
                (_conn, _sender, _path, _iface, _signal, params) => {
                    try {
                        const unpacked = params?.deep_unpack?.();
                        const ifaceName = unpacked?.[0];
                        const changed = unpacked?.[1];
                        if (ifaceName === DAEMON_IFACE && changed && 'CurrentWallpaperId' in changed) {
                            this._scheduleEvaluate('daemon-wallpaper-changed', 20, true);
                        }
                    } catch (_e) {}
                }
            );
        } catch (_e) {}
    }

    _loadPolicyFromDisk() {
        const candidates = [
            this._policyPath,
            ...this._extraCacheDirs.map(d => GLib.build_filenamev([d, POLICY_FILENAME])),
        ];
        let best = null;
        for (const path of candidates) {
            try {
                if (!GLib.file_test(path, GLib.FileTest.EXISTS))
                    continue;
                const [ok, bytes] = GLib.file_get_contents(path);
                if (!ok)
                    continue;
                const parsed = parsePolicyJson(new TextDecoder().decode(bytes));
                if (!best || (parsed.updatedAt ?? 0) >= (best.updatedAt ?? 0))
                    best = parsed;
            } catch (_e) {}
        }
        this._policy = best ?? { active: false, allowAutoAudio: false, desktopOnlyAudio: true, backend: 'waywallen' };
    }

    _isSystemMuted() {
        if (this._sink && typeof this._sink.is_muted === 'boolean')
            return this._sink.is_muted;
        const freshSink = this._mixerControl?.get_default_sink?.() ?? null;
        if (freshSink && typeof freshSink.is_muted === 'boolean')
            return freshSink.is_muted;
        return false;
    }

    _scheduleEvaluate(reason = 'signal', delayMs = null, resetApplied = false) {
        if (!this._enabled)
            return;
        if (resetApplied)
            this._lastAppliedMute = null;

        // Instant snapshot check to decide debounce delay: mute quickly (~10ms), resume carefully (~90ms)
        const quickSnap = collectDesktopVisibilitySnapshot(this._env);
        const quickDecision = evaluateDesktopAudio({
            policy: this._policy,
            snapshot: quickSnap,
            systemMuted: this._isSystemMuted(),
        });
        const targetDelay = delayMs !== null
            ? delayMs
            : (quickDecision.shouldMute ? 10 : 90);

        if (this._evalTimerId) {
            try { this._sourceRemove(this._evalTimerId); } catch (_e) {}
            this._evalTimerId = 0;
        }
        this._evalTimerId = this._timeoutAdd(targetDelay, () => {
            this._evalTimerId = 0;
            this.evaluateNow(reason);
            return GLib.SOURCE_REMOVE;
        });
    }

    evaluateNow(reason = 'manual') {
        if (!this._enabled)
            return null;
        this._loadPolicyFromDisk();
        const snapshot = collectDesktopVisibilitySnapshot(this._env);
        const systemMuted = this._isSystemMuted();
        const decision = evaluateDesktopAudio({
            policy: this._policy,
            snapshot,
            systemMuted,
        });
        this._lastDecisionReason = decision.reason;

        if (!decision.active) {
            this._lastAppliedMute = null;
            this._writeDesktopAudioState(true, decision.reason);
            return decision;
        }

        const key = `${this._policy.wallpaperId}:${this._policy.allowAutoAudio}:${this._policy.backend}`;
        const keyChanged = key !== this._lastWallpaperKey;
        if (keyChanged) {
            this._lastWallpaperKey = key;
            this._lastAppliedMute = null;
        }

        if (this._lastAppliedMute === decision.shouldMute)
            return decision;

        this._lastAppliedMute = decision.shouldMute;
        this._applyAudioMute(decision.shouldMute, `${reason}:${decision.reason}`);
        return decision;
    }

    _applyAudioMute(shouldMute, contextReason) {
        if (this._policy.backend === 'legacy_gtk') {
            this._writeDesktopAudioState(shouldMute, contextReason);
        }
        if (typeof this._onMuteCommand === 'function') {
            this._onMuteCommand(shouldMute, contextReason);
            return;
        }
        if (this._policy.backend === 'legacy_gtk')
            return;
        if (!this._dbus || typeof this._dbus.call !== 'function')
            return;

        const method = shouldMute ? 'Mute' : 'Unmute';
        try {
            this._dbus.call(
                DAEMON_BUS_NAME,
                DAEMON_OBJ_PATH,
                DAEMON_IFACE,
                method,
                null,
                null,
                Gio.DBusCallFlags.NO_AUTO_START,
                1500,
                null,
                (_conn, res) => {
                    try {
                        this._dbus.call_finish(res);
                    } catch (_e) {
                        // Daemon might have restarted or stopped; allow next evaluation to re-sync cleanly
                        this._lastAppliedMute = null;
                    }
                }
            );
        } catch (_e) {
            this._lastAppliedMute = null;
        }
    }

    _writeDesktopAudioState(muted, reason) {
        try {
            GLib.mkdir_with_parents(this._cacheDir, 0o755);
            const payload = JSON.stringify({
                muted: Boolean(muted),
                reason: String(reason ?? ''),
                updatedAt: Math.floor(Date.now() / 1000),
            });
            GLib.file_set_contents(this._desktopAudioPath, payload);
        } catch (_e) {}
    }
}
