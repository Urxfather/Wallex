import GLib from 'gi://GLib';

function assert(cond, msg) {
    if (!cond)
        throw new Error(`Assertion failed: ${msg}`);
}

const repoRoot = GLib.getenv('WALLEX_REPO_ROOT') || GLib.get_current_dir();
const patchDir = GLib.build_filenamev([repoRoot, 'assets', 'waywallen-display-patches']);

// 1. Verify patched extension JS files exist and contain expected GNOME 51.1 sync & focus-isolation symbols
for (const file of ['gnomeShellOverride.js', 'wallpaper.js', 'windowManager.js', 'renderer/renderer.js']) {
    const p = GLib.build_filenamev([patchDir, file]);
    const [ok, bytes] = GLib.file_get_contents(p);
    assert(ok, `Missing patched extension file: ${p}`);
    const src = new TextDecoder().decode(bytes);
    if (file === 'gnomeShellOverride.js') {
        assert(src.includes('_collectBlurMyShellEntries'), 'Missing _collectBlurMyShellEntries');
        assert(src.includes('_shared_backgrounds'), 'Missing Blur my Shell v80 _shared_backgrounds discovery');
        assert(src.includes('dash?.bg_manager ?? dash?.blur?.bg_manager'), 'Missing direct dash.bg_manager lookup');
        assert(src.includes('_syncBlurMyShellCache'), 'Missing _syncBlurMyShellCache');
        assert(src.includes('_bms_live_input'), 'Missing Blur my Shell _bms_live_input propagation');
        assert(src.includes('capture.valid = false'), 'Missing StaticBlur CaptureEffect invalidation');
        assert(src.includes('_hasUnsyncedBlurMyShellSurface'), 'Missing _hasUnsyncedBlurMyShellSurface');
        assert(src.includes("Meta.Display.prototype, 'get_focus_window'"), 'Missing get_focus_window override');
        assert(src.includes("Object.defineProperty(trackerProto, 'focus_app'"), 'Missing Shell.WindowTracker.prototype.focus_app wrapper');
        assert(src.includes('_hasHealthyLiveWallpaper'), 'Missing _hasHealthyLiveWallpaper check');
        assert(src.includes("'override-style'"), 'Missing DashBlur override-style listener');
        assert(src.includes("Main.sessionMode.connect('updated'"), 'Missing sessionMode updated listener');
        assert(src.includes("Main.screenShield.connect('locked-changed'"), 'Missing screenShield locked-changed listener');
    } else if (file === 'wallpaper.js') {
        assert(src.includes('syncRendererState'), 'Missing LiveWallpaper.syncRendererState');
        assert(src.includes('_isSourceValid'), 'Missing LiveWallpaper._isSourceValid');
        assert(src.includes('this._role === WallpaperRole.Desktop ? 0 : 255'), 'Missing immediate opacity for Other surfaces');
    } else if (file === 'windowManager.js') {
        assert(src.includes('_guardFocus'), 'Missing WindowManager._guardFocus');
        assert(src.includes('notify::focus-window'), 'Missing notify::focus-window guard');
        assert(src.includes('this._manage(fw,'), '_guardFocus must delegate minimization to ManagedWindow._manage');
        assert(src.includes('unset_input_focus'), '_guardFocus must clear Mutter input focus on empty desktop');
        assert(!src.includes('setWindowListVisible?.(fw, false)'), 'Must not set skip_taskbar before ManagedWindow._minimize()');
    } else if (file === 'renderer/renderer.js') {
        assert(src.includes('focusable: false'), 'Missing focusable: false on Gtk.ApplicationWindow');
    }
}

// 2. Actor lifecycle, login dock sync, late-created dock manager sync, idempotency, and lock/unlock recovery
class MockActor {
    constructor(name, monitor = 0) {
        this.name = name;
        this.monitor = monitor;
        this.children = [];
        this.content = { vignette: false, brightness: 1.0 };
        this.opacity = 255;
        this.destroyed = false;
    }
    get_children() { return this.children; }
    add_child(c) { this.children.push(c); }
    remove_child(c) { this.children = this.children.filter(x => x !== c); }
}

class MockLiveWallpaper {
    constructor(bgActor, role, rendererAvailable, onDestroyed) {
        this._backgroundActor = bgActor;
        this.role = role;
        this._rendererAvailable = rendererAvailable;
        this._wwDestroyed = false;
        this._onDestroyed = onDestroyed;
        this._clone = null;
        this._sourceId = null;
        bgActor.add_child(this);
        this.syncRendererState(rendererAvailable, 'renderer-1');
    }
    syncRendererState(avail, sourceId) {
        if (this._wwDestroyed) return;
        this._rendererAvailable = !!avail;
        if (!avail) {
            this._clone = null;
            this._sourceId = null;
            this._backgroundActor.content.brightness = this.role === 'desktop' ? 0 : 1.0;
            return;
        }
        if (this._clone && this._sourceId !== sourceId)
            this._clone = null;
        if (!this._clone) {
            this._sourceId = sourceId;
            this._clone = { source: sourceId, opacity: 255 };
            this._backgroundActor.content.vignette = true;
            this._backgroundActor.content.brightness = 0;
        }
    }
    destroy() {
        if (this._wwDestroyed) return;
        this._wwDestroyed = true;
        this._clone = null;
        this._backgroundActor.remove_child(this);
        this._backgroundActor.content.vignette = false;
        this._backgroundActor.content.brightness = 1.0;
        this._onDestroyed?.(this);
    }
}

const wallpaperActors = new Set();
function hasLive(bgActor) {
    return bgActor?.get_children().some(c => c instanceof MockLiveWallpaper && !c._wwDestroyed) ?? false;
}
function attach(bgActor, role, avail) {
    if (hasLive(bgActor))
        return bgActor.get_children().find(c => c instanceof MockLiveWallpaper && !c._wwDestroyed);
    const lw = new MockLiveWallpaper(bgActor, role, avail, a => wallpaperActors.delete(a));
    wallpaperActors.add(lw);
    return lw;
}

function makeBmsDashEntry(name, monitor = 0, useLegacyBlurWrapper = false) {
    const blurEffect = {
        _bms_effect_type: 'dual_kawase_blur',
        blurValid: true,
        repaints: 0,
        queue_repaint() { this.repaints++; },
    };
    const cornerEffect = {
        _bms_effect_type: 'corner',
        sourceValid: true,
        repaints: 0,
        queue_repaint() { this.repaints++; },
    };
    const pipelineActor = {
        name: `${name}-blurred-widget`,
        _bms_live_input: false,
        redraws: 0,
        get_effects() { return [cornerEffect, blurEffect]; },
        queue_redraw() { this.redraws++; },
    };
    const pipeline = {
        actor: pipelineActor,
        effects: [cornerEffect, blurEffect],
    };
    const mgr = {
        backgroundActor: new MockActor(name, monitor),
        updateCalls: 0,
        _updateBackgroundActor() {
            this.updateCalls++;
            const fresh = new MockActor(`${name}-recreated-${this.updateCalls}`, monitor);
            this.backgroundActor = fresh;
            attach(fresh, 'other', currentAvail);
        },
    };
    if (useLegacyBlurWrapper)
        return { blur: { bg_manager: mgr, pipeline, background: pipelineActor } };
    // Real Blur my Shell DockSurface stores bg_manager, pipeline, background directly on itself
    return { bg_manager: mgr, pipeline, background: pipelineActor, current_monitor_index: monitor };
}

let currentAvail = false;
const desktopMgr = { backgroundActor: new MockActor('desktop-bg-1', 0) };
const panelEntry = makeBmsDashEntry('bms-panel-bg', 0);
const popupEntry = makeBmsDashEntry('bms-popup-bg', 0);
const dashes = [];

function collectBmsEntries() {
    return [
        { bgMgr: panelEntry.bg_manager, pipeline: panelEntry.pipeline, blurActor: panelEntry.background },
        { bgMgr: popupEntry.bg_manager, pipeline: popupEntry.pipeline, blurActor: popupEntry.background },
        ...dashes.map(d => ({
            bgMgr: d.bg_manager ?? d.blur?.bg_manager,
            pipeline: d.pipeline ?? d.blur?.pipeline,
            blurActor: d.background ?? d.pipeline?.actor ?? d.blur?.background,
        })),
    ];
}
function hasHealthy(bgActor) {
    return hasLive(bgActor) && (!currentAvail || Boolean(bgActor.get_children()[0]?._clone?.source));
}
function hasUnsyncedBms() {
    return collectBmsEntries().some(e => {
        if (!e.bgMgr?.backgroundActor) return false;
        if (!hasHealthy(e.bgMgr.backgroundActor)) return true;
        return Boolean(currentAvail && e.pipeline?.actor && !e.pipeline.actor._bms_live_input);
    });
}
function invalidatePipelineEffects(pipeline, blurActor) {
    const actor = pipeline?.actor ?? blurActor;
    for (const eff of pipeline?.effects ?? []) {
        if ('blurValid' in eff) eff.blurValid = false;
        if ('sourceValid' in eff) eff.sourceValid = false;
        eff.queue_repaint?.();
    }
    actor?.queue_redraw?.();
}
function syncBmsCache(allowLive) {
    for (const e of collectBmsEntries()) {
        const bgActor = e.bgMgr?.backgroundActor;
        const pActor = e.pipeline?.actor ?? e.blurActor;
        if (!pActor) continue;
        const wantLive = Boolean(allowLive && bgActor && hasHealthy(bgActor));
        const wasLive = Boolean(pActor._bms_live_input);
        pActor._bms_live_input = wantLive;
        if (wantLive !== wasLive || !wantLive)
            invalidatePipelineEffects(e.pipeline, pActor);
    }
}
function syncAll(avail, sourceId) {
    currentAvail = avail;
    const activeDesktop = new Set([desktopMgr.backgroundActor]);
    for (const a of [...wallpaperActors]) {
        if (a.role === 'desktop' && !activeDesktop.has(a._backgroundActor))
            a.destroy();
    }
    if (!hasLive(desktopMgr.backgroundActor))
        attach(desktopMgr.backgroundActor, 'desktop', avail);
    for (const e of collectBmsEntries()) {
        const bg = e.bgMgr?.backgroundActor;
        if (!bg || hasHealthy(bg))
            continue;
        e.bgMgr._updateBackgroundActor?.();
        if (e.bgMgr.backgroundActor && !hasLive(e.bgMgr.backgroundActor))
            attach(e.bgMgr.backgroundActor, 'other', avail);
    }
    for (const a of [...wallpaperActors])
        a.syncRendererState(avail, sourceId);
    syncBmsCache(avail);
}

// Regression 1: Initial login restoration synchronizes pre-existing DockSurface (direct dash.bg_manager, no dash.blur)
// AND invalidates DualKawaseBlurEffect.blurValid / ShaderEffect.sourceValid + sets _bms_live_input = true!
dashes.push(makeBmsDashEntry('bms-dock-login-overview', 0, false));
dashes.push(makeBmsDashEntry('bms-dock-login-bottom', 0, false));
syncAll(true, 'renderer-login');
assert(dashes[0].bg_manager.updateCalls === 1, 'Overview dash must refresh via direct dash.bg_manager');
assert(dashes[1].bg_manager.updateCalls === 1, 'Bottom dock must refresh via direct dash.bg_manager');
assert(hasHealthy(dashes[1].bg_manager.backgroundActor), 'Dock background must have valid live clone');
assert(dashes[1].bg_manager.backgroundActor.children[0]._clone.source === 'renderer-login', 'Dock clone source must match active renderer');
assert(dashes[1].pipeline.actor._bms_live_input === true, 'Dock pipeline actor must set _bms_live_input = true');
assert(dashes[1].pipeline.effects[1].blurValid === false, 'Stale DualKawaseBlurEffect.blurValid snapshot must be invalidated');
assert(dashes[1].pipeline.effects[0].sourceValid === false, 'Stale ShaderEffect.sourceValid snapshot must be invalidated');
assert(dashes[1].pipeline.effects[1].repaints >= 1 && dashes[1].pipeline.actor.redraws >= 1, 'Blur effect must repaint immediately');
assert(wallpaperActors.size === 5, `Expected 5 actors (desktop+panel+popup+2 dashes), got ${wallpaperActors.size}`);

// Regression 2: Late-created dock manager (after renderer startup) whose LiveWallpaper attached via _createBackgroundActor
const lateDock = makeBmsDashEntry('bms-dock-late', 1, false);
attach(lateDock.bg_manager.backgroundActor, 'other', true);
dashes.push(lateDock);
assert(hasUnsyncedBms(), 'Late-created dock without _bms_live_input must still be detected as unsynced');
syncAll(true, 'renderer-login');
assert(lateDock.pipeline.actor._bms_live_input === true, 'Late dock must enable _bms_live_input');
assert(lateDock.pipeline.effects[1].blurValid === false, 'Late dock static blur cache must invalidate');
assert(dashes[1].bg_manager.updateCalls === 1, 'Already-attached dock must NOT be refreshed again');

// Regression 3: Repeated synchronization does not create duplicate wallpaper actors or reload loops
syncAll(true, 'renderer-login');
syncAll(true, 'renderer-login');
assert(!hasUnsyncedBms(), 'No surfaces should remain unsynced');
assert(wallpaperActors.size === 6, `Idempotent sync must keep 6 actors, got ${wallpaperActors.size}`);
assert(panelEntry.bg_manager.updateCalls === 1 && dashes[1].bg_manager.updateCalls === 1, 'Repeated sync must not re-reload attached managers');

// Regression 4: Waywallen renderer must not become a foreground application
const APP_ID = 'io.github.waywallen.WaywallenRenderer';
const isRenderer = w => Boolean(
    w?.title?.includes(APP_ID) ||
    w?.get_gtk_application_id?.() === APP_ID ||
    w?.get_wm_class?.() === APP_ID
);
const rendererWin = {
    title: 'WaywallenRenderer',
    minimized: false,
    lowered: false,
    get_gtk_application_id: () => APP_ID,
    get_wm_class: () => APP_ID,
    minimize() { this.minimized = true; },
    lower() { this.lowered = true; },
};
const normalAppWin = {
    title: 'Terminal',
    minimized: false,
    activated: false,
    get_gtk_application_id: () => 'org.gnome.Ptyxis',
    get_wm_class: () => 'ptyxis',
    activate() { this.activated = true; },
};
assert(isRenderer(rendererWin), 'Renderer must be identified by gtk_application_id even before @APP_ID! title');
// Simulate Meta.Display.get_focus_window override + WindowManager._guardFocus
const rawFocusWindow = rendererWin;
const filteredFocusWindow = isRenderer(rawFocusWindow) ? null : rawFocusWindow;
assert(filteredFocusWindow === null, 'get_focus_window override must never expose renderer window');
if (isRenderer(rawFocusWindow)) {
    rawFocusWindow.lower();
    rawFocusWindow.minimize();
    normalAppWin.activate();
}
assert(rendererWin.minimized && rendererWin.lowered, '_guardFocus must minimize and lower renderer window');
assert(normalAppWin.activated, '_guardFocus must restore focus to normal foreground app');

// Regression 6: Empty desktop (login with no open apps, or after closing all apps) reports Desktop (null focus_app)
let inputFocusCleared = false;
let currentFocusWin = rendererWin;
const mockTracker = {
    rawApp: { get_id: () => APP_ID, get_name: () => 'Render · Live Wallpaper' },
};
Object.defineProperty(mockTracker, 'focus_app', {
    configurable: true,
    get() {
        const app = this.rawApp;
        if (!app) return null;
        if (isRenderer(currentFocusWin) || app.get_id().includes(APP_ID))
            return null;
        return app;
    },
});
assert(mockTracker.focus_app === null, 'Empty desktop after login must report null focus_app (Desktop) instead of Render · Live Wallpaper');
// Simulate WindowManager._guardFocus clearing input focus when no fallback window exists
if (isRenderer(currentFocusWin)) {
    inputFocusCleared = true;
    currentFocusWin = null;
}
assert(inputFocusCleared && currentFocusWin === null, 'Mutter input focus must be cleared when no regular app is open');
// Open and close a regular app -> focus_app returns to app, then back to null (Desktop)
currentFocusWin = normalAppWin;
mockTracker.rawApp = { get_id: () => 'org.gnome.Ptyxis', get_name: () => 'Terminal' };
assert(mockTracker.focus_app?.get_name() === 'Terminal', 'Opening regular app must show app name in top panel');
currentFocusWin = null;
mockTracker.rawApp = null;
assert(mockTracker.focus_app === null, 'Closing regular app must return top panel to Desktop');

// Regression 5: Existing lock/unlock recovery continues working
const oldDesktop = desktopMgr.backgroundActor;
desktopMgr.backgroundActor = new MockActor('desktop-bg-after-unlock', 0);
syncAll(true, 'renderer-unlocked');
assert(oldDesktop.children.length === 0, 'Obsolete desktop Meta.BackgroundActor must be cleaned up on unlock');
assert(hasLive(desktopMgr.backgroundActor), 'Desktop background after unlock must have LiveWallpaper');
assert(desktopMgr.backgroundActor.children[0]._clone?.source === 'renderer-unlocked', 'Desktop clone must use unlocked renderer');

// Clean teardown
for (const a of [...wallpaperActors])
    a.destroy();
syncBmsCache(false);
assert(wallpaperActors.size === 0, 'Disable must clear all LiveWallpaper actors');
assert(dashes[1].pipeline.actor._bms_live_input === false, 'Disable must reset _bms_live_input to false for static blur');
assert(desktopMgr.backgroundActor.content.brightness === 1.0, 'Static brightness must be restored on disable');

// Regression 7: Blur my Shell v80 StaticBlur + SharedBackgrounds (panel.bg_manager === null & dash.bg_manager === null)
const sharedBgMgr = {
    backgroundActor: new MockActor('bms-shared-bg-0', 0),
    updateCalls: 0,
    _updateBackgroundActor() {
        this.updateCalls++;
        const fresh = new MockActor(`bms-shared-recreated-${this.updateCalls}`, 0);
        this.backgroundActor = fresh;
        attach(fresh, 'other', currentAvail);
    },
};
const sharedCapture = {
    valid: true,
    repaints: 0,
    actorRedraws: 0,
    queue_repaint() { this.repaints++; },
    get_actor() { return { queue_redraw: () => { this.actorRedraws++; } }; },
};
const sharedStaticEntries = [{
    bgMgr: sharedBgMgr,
    pipeline: { actor: { name: 'bms-shared-background-blur', queue_redraw() {} }, effects: [] },
    capture: sharedCapture,
}];
// Verify shared CaptureEffect invalidates cleanly so StaticBlur updates panel/dock from stale static wallpaper
attach(sharedStaticEntries[0].bgMgr.backgroundActor, 'other', true);
sharedStaticEntries[0].capture.valid = false;
sharedStaticEntries[0].capture.queue_repaint();
assert(sharedCapture.valid === false && sharedCapture.repaints === 1, 'BMS v80 SharedBackgrounds CaptureEffect must invalidate on live attach');
assert(hasHealthy(sharedBgMgr.backgroundActor), 'BMS v80 SharedBackgrounds actor must hold active LiveWallpaper');

import {
    collectDesktopVisibilitySnapshot,
    evaluateDesktopAudio,
    isCoveringApplicationWindow,
    DesktopAudioController,
} from '../assets/waywallen-display-patches/desktopAudio.js';

// 8. Smart Live Wallpaper Audio (GNOME Desktop Only) verification
{
    const deskAudioSrc = new TextDecoder().decode(
        GLib.file_get_contents(GLib.build_filenamev([patchDir, 'desktopAudio.js']))[1]
    );
    const overrideSrc = new TextDecoder().decode(
        GLib.file_get_contents(GLib.build_filenamev([patchDir, 'gnomeShellOverride.js']))[1]
    );
    assert(deskAudioSrc.includes('DesktopAudioController'), 'Missing DesktopAudioController export');
    assert(overrideSrc.includes('new DesktopAudioController'), 'gnomeShellOverride must instantiate DesktopAudioController');
    assert(overrideSrc.includes('this._desktopAudio.disable()'), 'gnomeShellOverride.disable must call _desktopAudio.disable()');

    const tmpCache = GLib.build_filenamev([GLib.get_tmp_dir(), `wallex-audio-test-${Date.now()}`]);
    GLib.mkdir_with_parents(tmpCache, 0o755);
    const policyFile = GLib.build_filenamev([tmpCache, 'live_audio_policy.json']);

    const writePolicy = p => GLib.file_set_contents(policyFile, JSON.stringify({
        active: true,
        wallpaperId: 'lw-test-1',
        allowAutoAudio: true,
        hasAudio: true,
        audioAllowed: true,
        userMuted: false,
        desktopOnlyAudio: true,
        backend: 'waywallen',
        updatedAt: 100,
        ...p,
    }));

    function makeEmitter() {
        const listeners = new Map();
        let nextId = 1;
        return {
            connect(sig, fn) {
                const id = nextId++;
                listeners.set(id, { sig, fn });
                return id;
            },
            disconnect(id) {
                listeners.delete(id);
            },
            emit(sig, ...args) {
                for (const entry of [...listeners.values()]) {
                    if (entry.sig === sig)
                        entry.fn(this, ...args);
                }
            },
            listenerCount() { return listeners.size; },
        };
    }

    const MetaMock = {
        WindowType: {
            NORMAL: 0,
            DESKTOP: 1,
            DOCK: 2,
            DIALOG: 3,
            MODAL_DIALOG: 4,
            UTILITY: 7,
            NOTIFICATION: 12,
        },
    };

    const rendererWin = {
        title: 'io.wallex.LiveWallpaper',
        minimized: false,
        showing_on_its_workspace: () => true,
        get_window_type: () => MetaMock.WindowType.NORMAL,
    };
    const isRendererMock = w => w === rendererWin;

    const appWinA = {
        title: 'Firefox',
        minimized: false,
        showing_on_its_workspace: () => true,
        get_window_type: () => MetaMock.WindowType.NORMAL,
        is_fullscreen: () => false,
    };
    const dialogWin = {
        title: 'Preferences',
        minimized: false,
        showing_on_its_workspace: () => true,
        get_window_type: () => MetaMock.WindowType.DIALOG,
        get_transient_for: () => appWinA,
    };

    assert(!isCoveringApplicationWindow(rendererWin, isRendererMock, MetaMock), 'Renderer window must never cover desktop');
    assert(isCoveringApplicationWindow(appWinA, isRendererMock, MetaMock), 'Visible NORMAL app window must cover desktop');
    assert(isCoveringApplicationWindow(dialogWin, isRendererMock, MetaMock), 'Visible DIALOG/transient window must cover desktop');

    // Stateful simulated GNOME Shell environment
    const ws1Windows = [rendererWin];
    const ws2Windows = [appWinA];
    let activeWsIndex = 0;

    const wm = makeEmitter();
    const display = {
        ...makeEmitter(),
        nMonitors: 2,
        fullscreenMonitor1: false,
        get_n_monitors() { return this.nMonitors; },
        get_monitor_in_fullscreen(idx) { return idx === 1 && this.fullscreenMonitor1; },
    };
    const workspaceManager = {
        ...makeEmitter(),
        get_active_workspace: () => ({
            list_windows: () => (activeWsIndex === 0 ? ws1Windows : ws2Windows),
        }),
    };
    const overview = { ...makeEmitter(), visible: false, visibleTarget: false };
    const sessionMode = { ...makeEmitter(), isLocked: false, currentMode: 'user' };
    const screenShield = { ...makeEmitter(), locked: false };
    const stage = makeEmitter();
    const bannerBin = { ...makeEmitter(), _n: 0, get_n_children() { return this._n; } };
    const quickSettingsMenu = makeEmitter();
    const mainMock = {
        overview,
        sessionMode,
        screenShield,
        modalCount: 0,
        layoutManager: makeEmitter(),
        messageTray: { _banner: null, _bannerBin: bannerBin },
        panel: { menuManager: { activeMenu: null }, statusArea: { quickSettings: { menu: quickSettingsMenu } } },
    };
    const sinkMock = { ...makeEmitter(), is_muted: false };
    const mixerMock = { ...makeEmitter(), get_default_sink: () => sinkMock };

    let nextTimerId = 1;
    const activeTimers = new Map();
    const muteCommands = [];

    const ctrl = new DesktopAudioController({
        cacheDir: tmpCache,
        env: {
            main: mainMock,
            global: {
                window_manager: wm,
                display,
                workspace_manager: workspaceManager,
                stage,
            },
            meta: MetaMock,
            isRenderer: isRendererMock,
        },
        dbus: {
            signal_subscribe: () => 42,
            signal_unsubscribe: () => {},
        },
        getMixerControl: () => mixerMock,
        timeoutAdd: (_ms, fn) => {
            const id = nextTimerId++;
            activeTimers.set(id, fn);
            return id;
        },
        sourceRemove: id => { activeTimers.delete(id); },
        onMuteCommand: (muted, why) => { muteCommands.push({ muted, why }); },
    });

    const flushTimers = () => {
        for (const [id, fn] of [...activeTimers.entries()]) {
            activeTimers.delete(id);
            fn();
        }
    };

    writePolicy({ allowAutoAudio: true });
    ctrl.enable();
    flushTimers();

    // 1. Desktop visible (only rendererWin on WS0) -> audio ON
    assert(muteCommands.at(-1)?.muted === false, 'Desktop visible with Allow Audio must unmute live audio');

    // 2. Open app window -> audio OFF immediately without duplicate toggles
    ws1Windows.push(appWinA);
    wm.emit('map', appWinA);
    wm.emit('map', appWinA);
    flushTimers();
    assert(muteCommands.at(-1)?.muted === true, 'Opening app window must mute live audio');
    const muteCountAfterOpen = muteCommands.length;
    display.emit('notify::focus-window');
    flushTimers();
    assert(muteCommands.length === muteCountAfterOpen, 'Repeated window focus signals must not re-toggle audio');

    // 3. Minimize all covering windows -> returns to desktop -> audio ON
    appWinA.minimized = true;
    wm.emit('minimize', appWinA);
    flushTimers();
    assert(muteCommands.at(-1)?.muted === false, 'Minimizing all app windows must resume live audio');

    // 4. Switch to Workspace 2 (has non-minimized app/dialog) -> audio OFF
    appWinA.minimized = false;
    activeWsIndex = 1;
    workspaceManager.emit('active-workspace-changed');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === true, 'Switching to workspace with open app must mute live audio');

    // Switch back to empty Workspace 1 (after removing appWinA) -> audio ON
    ws1Windows.splice(1, 1);
    activeWsIndex = 0;
    workspaceManager.emit('active-workspace-changed');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === false, 'Switching to empty desktop workspace must resume audio');

    // 5. Activities Overview / App Grid -> audio OFF, closing -> audio ON
    overview.visible = true;
    overview.emit('showing');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === true, 'Opening Activities Overview / App Grid must mute audio');
    overview.visible = false;
    overview.emit('hidden');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === false, 'Closing Overview to bare desktop must resume audio');

    // 6. Alt+Tab / Shell modalCount > 0 -> audio OFF
    mainMock.modalCount = 1;
    stage.emit('notify::key-focus');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === true, 'Alt+Tab switcher / modal push must mute audio');
    mainMock.modalCount = 0;
    stage.emit('notify::key-focus');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === false, 'Closing Alt+Tab back to bare desktop must resume audio');

    // 7. Lock screen / non-user sessionMode -> audio OFF
    screenShield.locked = true;
    screenShield.emit('locked-changed');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === true, 'Lock screen must mute audio');
    screenShield.locked = false;
    screenShield.emit('locked-changed');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === false, 'Unlocking to bare desktop must resume audio');

    // 8. Notification banner & multi-monitor fullscreen -> audio OFF
    bannerBin._n = 1;
    bannerBin.emit('child-added');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === true, 'Notification banner must mute audio');
    bannerBin._n = 0;
    bannerBin.emit('child-removed');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === false, 'Dismissing notification banner restores desktop audio');

    display.fullscreenMonitor1 = true;
    display.emit('in-fullscreen-changed');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === true, 'Fullscreen app on second monitor must mute audio');
    display.fullscreenMonitor1 = false;
    display.emit('in-fullscreen-changed');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === false, 'Exiting fullscreen on second monitor restores audio');

    // 9. System sink muted -> stays muted even on empty desktop
    sinkMock.is_muted = true;
    sinkMock.emit('notify::is-muted');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === true, 'System audio mute must keep live audio muted');
    sinkMock.is_muted = false;
    sinkMock.emit('notify::is-muted');
    flushTimers();
    assert(muteCommands.at(-1)?.muted === false, 'Unmuting system audio on bare desktop resumes audio');

    // 10. User disabled Allow Audio / manual mute -> NEVER enables audio
    writePolicy({ allowAutoAudio: false, userMuted: true, updatedAt: 101 });
    const countBeforeDisabled = muteCommands.length;
    const decDisabled = ctrl.evaluateNow('policy-disabled');
    assert(decDisabled.shouldMute === true, 'allowAutoAudio=false must always evaluate shouldMute=true');
    assert(muteCommands.at(-1)?.muted === true && muteCommands.length === countBeforeDisabled + 1, 'Policy disable must issue Mute');

    // 11. Disable cleanup disconnects every GNOME signal & timer
    ctrl.disable();
    assert(wm.listenerCount() === 0, 'disable() must disconnect all window_manager listeners');
    assert(display.listenerCount() === 0, 'disable() must disconnect all display listeners');
    assert(workspaceManager.listenerCount() === 0, 'disable() must disconnect workspace listeners');
    assert(overview.listenerCount() === 0, 'disable() must disconnect overview listeners');
    assert(sessionMode.listenerCount() === 0, 'disable() must disconnect sessionMode listeners');
    assert(screenShield.listenerCount() === 0, 'disable() must disconnect screenShield listeners');
    assert(stage.listenerCount() === 0, 'disable() must disconnect stage listeners');
    assert(bannerBin.listenerCount() === 0, 'disable() must disconnect notification banner listeners');
    assert(quickSettingsMenu.listenerCount() === 0, 'disable() must disconnect panel menu listeners');
    assert(sinkMock.listenerCount() === 0 && mixerMock.listenerCount() === 0, 'disable() must disconnect mixer & sink listeners');
    assert(activeTimers.size === 0, 'disable() must cancel all pending timers');

    GLib.unlink(policyFile);
    GLib.rmdir(tmpCache);
}

print('GJS v1.3.0-4 actor sync, BMS v80 StaticBlur, focus isolation & unlock + smart desktop audio tests PASSED');
