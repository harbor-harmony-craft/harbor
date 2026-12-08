import { RustAbility } from "@ohos-rs/ability";
import { AbilityConstant, common, Configuration, ConfigurationConstant, Want, wantConstant } from "@kit.AbilityKit";
import { unifiedDataChannel, uniformTypeDescriptor } from "@kit.ArkData";
import { display, NodeContent, window } from "@kit.ArkUI";
import { print } from "@kit.BasicServicesKit";
import { fileIo as fs, fileUri, picker } from "@kit.CoreFileKit";
import { pointer } from "@kit.InputKit";
import { http } from "@kit.NetworkKit";
import { util } from "@kit.ArkTS";

/** Standard file/image UTD types accepted by `Column.allowDrop(...)` on every Craft shell page. */
export const SHELL_DROP_TYPES: Array<uniformTypeDescriptor.UniformDataType> = [
  uniformTypeDescriptor.UniformDataType.FILE,
  uniformTypeDescriptor.UniformDataType.FILE_URI,
  uniformTypeDescriptor.UniformDataType.IMAGE,
];

export interface NativeWindowStageCallback {
  onAbilityCreate?: (want: string) => void;
  onWindowStageCreate?: () => void;
}

export interface NativeLifecycle {
  windowStageEventCallback?: NativeWindowStageCallback;
}

export interface RenderHelper {
  exit: (code: number) => void;
  createWebview: () => void;
}

/**
 * Typed view over the NAPI functions exported by `eframe_ohos_host::export_napi_bridge!()` plus
 * the `#[ability]` lifecycle (`init`, `render`).
 */
export interface ShellNative {
  init: () => NativeLifecycle;
  render: (helper: RenderHelper, slot: NodeContent) => void;
  setTracePath: (path: string) => void;
  setSystemLanguage: (tag: string) => void;
  setSystemDark: (dark: boolean) => void;
  setSystemDisplayMetrics: (density: number, fontSizeScale: number, fontWeightScale: number) => void;
  setBaseUiScale?: (scale: number) => void;
  takeUiDark?: () => boolean;
  setRequestHandler: (callback: () => void) => void;
  clearRequestHandler: () => void;
  takeRequest: () => number;
  takePrintLength: () => number;
  takePrintBase64: () => string;
  takeSaveName: () => string;
  takeSaveBase64: () => string;
  deliverFile: (name: string, base64: string, handle?: number) => boolean;
  deliverFileCancelled: () => void;
  deliverPicture: (name: string, base64: string) => boolean;
  deliverPictureCancelled: () => void;
  deliverSavePick: (handle: number, name: string) => void;
  takeCursorStyle: () => number;
  takeOpenFilters: () => string;
  takeOpenMultiple: () => boolean;
  takeSavePickName: () => string;
  takeSavePickExtensions: () => string;
  takeWriteHandle: () => number;
  takeWriteBase64: () => string;
  setWindowGeometry: (windowId: number, left: number, top: number) => void;
  setTitleButtonRect?: (right: number, top: number, width: number, height: number) => void;
  takeUrl: () => string;
  takeTitle: () => string;
  takeHostFetchRequest?: () => string;
  deliverHostFetchResult?: (id: number, ok: boolean, bodyOrError: string) => void;
  requestClose: () => boolean;
  saveFinished: (ok: boolean, name?: string, handle?: number) => void;
  entryRan: () => boolean;
  started: () => boolean;
  frames: () => number;
  lastResult: () => string;
}

export interface ShellBridgeOptions {
  /** Native library stem (without `lib`/`.so`), e.g. `"eframe_ohos_spike"`. */
  moduleName: string;
  /** Document picker filters for File -> Open; omit to allow any file type. */
  openFileFilters?: string[];
}

/** Active `ShellAbility` instance in this process, so `ShellBridge` can trigger window restore. */
let activeShellAbility: ShellAbility | null = null;
let activeShellBridge: ShellBridge | null = null;
const pendingOpenUris: string[] = [];

function extractFileUrisFromWant(want: Want | undefined): string[] {
  const result: string[] = [];
  if (want === undefined || want === null) {
    return result;
  }
  const addIfFileUri = (candidate: string | undefined): void => {
    if (candidate === undefined || candidate.length === 0) {
      return;
    }
    if (
      (candidate.startsWith("file://") || candidate.startsWith("content://") || candidate.startsWith("/")) &&
      !result.includes(candidate)
    ) {
      result.push(candidate);
    }
  };
  addIfFileUri(want.uri);
  const params = want.parameters;
  if (params !== undefined) {
    const streamVal: Object | undefined = params["ability.params.stream"];
    if (Array.isArray(streamVal)) {
      for (let i = 0; i < streamVal.length; i++) {
        const item: Object = streamVal[i];
        if (typeof item === "string") {
          addIfFileUri(item as string);
        }
      }
    }
  }
  return result;
}

/**
 * Reusable `UIAbility` base class for every Craft app running on `eframe-ohos-host`.
 *
 * Subclasses only set `moduleName`, `pageRoute`, and return their static `import native from
 * "lib<module>.so"` object from `getNative()`.
 */
export abstract class ShellAbility extends RustAbility {
  public defaultPage: boolean = false;
  protected pageRoute: string = "pages/Index";
  protected frameless: boolean = true;
  /** When `frameless` is true, keep HarmonyOS's native top-right min/max/close buttons overlaid. */
  protected showSystemTitleButtons: boolean = true;
  /** Unscaled app title bar height in egui logical points (`32` for WordCraft/PhotoCraft, `36` MailCraft, `38` GridCraft). */
  protected baseTitleBarPt: number = 32;
  /** Baseline HarmonyOS PC UI scale (must match `eframe_ohos_host::DEFAULT_OHOS_UI_SCALE`). */
  protected baseUiScale: number = 1.25;
  protected windowStage: window.WindowStage | null = null;
  private ownLifecycle: NativeLifecycle | null = null;
  private isForeground: boolean = false;
  private currentWindowStatus: window.WindowStatusType = window.WindowStatusType.FLOATING;
  private lastVisibleWindowStatus: window.WindowStatusType = window.WindowStatusType.FLOATING;
  private pendingRestoreForPrompt: boolean = false;
  private displayChangeListener: ((displayId: number) => void) | null = null;
  private uiDarkMode: boolean | null = null;

  protected abstract getNative(): ESObject;

  async onCreate(want: Want, launchParam: AbilityConstant.LaunchParam): Promise<void> {
    activeShellAbility = this;
    const native = this.getNative() as ShellNative;
    try {
      this.context.getApplicationContext().setColorMode(ConfigurationConstant.ColorMode.COLOR_MODE_NOT_SET);
    } catch (_error) {
      // System default already follows OS colour mode.
    }
    try {
      native.setTracePath(this.context.filesDir);
    } catch (error) {
      console.warn(`${this.moduleName} cannot set trace path: ${String(error)}`);
    }
    this.reportConfiguration(this.context.config);
    this.handleOpenWant(want);
    try {
      this.displayChangeListener = (_displayId: number) => {
        this.reportConfiguration(this.context.config);
      };
      display.on("change", this.displayChangeListener);
    } catch (_error) {
      // Optional if display change events are unavailable.
    }
    try {
      await super.onCreate(want, launchParam);
    } catch (error) {
      console.error(`${this.moduleName} ability base failed: ${String(error)}`);
    }
    if (!native.entryRan()) {
      console.error(`${this.moduleName} ability base did not start native loop`);
      this.startNativeLifecycle();
    }
  }

  onDestroy(): void {
    if (this.displayChangeListener !== null) {
      try {
        display.off("change", this.displayChangeListener);
      } catch (_error) {
        // Ignore teardown errors.
      }
      this.displayChangeListener = null;
    }
    super.onDestroy();
  }

  private readDisplayDensity(displayId?: number): number {
    try {
      if (displayId !== undefined && displayId >= 0) {
        const d = display.getDisplayByIdSync(displayId);
        if (d.densityPixels > 0) {
          return d.densityPixels;
        }
      }
    } catch (_error) {
      // Fall back to default display below.
    }
    try {
      const d = display.getDefaultDisplaySync();
      return d.densityPixels > 0 ? d.densityPixels : 0;
    } catch (_error) {
      return 0;
    }
  }

  private reportConfiguration(config: Configuration): void {
    const native = this.getNative() as ShellNative;
    if (config.language !== undefined && config.language.length > 0) {
      try {
        native.setSystemLanguage(config.language);
      } catch (error) {
        console.warn(`${this.moduleName} cannot report language: ${String(error)}`);
      }
    }
    if (
      config.colorMode === ConfigurationConstant.ColorMode.COLOR_MODE_DARK ||
      config.colorMode === ConfigurationConstant.ColorMode.COLOR_MODE_LIGHT
    ) {
      try {
        native.setSystemDark(config.colorMode === ConfigurationConstant.ColorMode.COLOR_MODE_DARK);
      } catch (error) {
        console.warn(`${this.moduleName} cannot report colour scheme: ${String(error)}`);
      }
    }
    const density = this.readDisplayDensity(config.displayId);
    const fontSizeScale =
      config.fontSizeScale !== undefined && config.fontSizeScale > 0 ? config.fontSizeScale : 1.0;
    const fontWeightScale =
      config.fontWeightScale !== undefined && config.fontWeightScale > 0 ? config.fontWeightScale : 1.0;
    console.info(
      `${this.moduleName} display metrics: density=${density} fontSizeScale=${fontSizeScale} fontWeightScale=${fontWeightScale} screenDensity=${config.screenDensity}`,
    );
    try {
      native.setBaseUiScale?.(this.baseUiScale);
    } catch (error) {
      console.warn(`${this.moduleName} cannot report base UI scale: ${String(error)}`);
    }
    try {
      native.setSystemDisplayMetrics(density, fontSizeScale, fontWeightScale);
    } catch (error) {
      console.warn(`${this.moduleName} cannot report display metrics: ${String(error)}`);
    }
  }

  private effectiveColorMode(systemColorMode?: ConfigurationConstant.ColorMode): ConfigurationConstant.ColorMode | undefined {
    if (this.uiDarkMode !== null) {
      return this.uiDarkMode
        ? ConfigurationConstant.ColorMode.COLOR_MODE_DARK
        : ConfigurationConstant.ColorMode.COLOR_MODE_LIGHT;
    }
    return systemColorMode ?? this.context.config.colorMode;
  }

  public setUiDarkMode(dark: boolean): void {
    if (this.uiDarkMode === dark) {
      return;
    }
    this.uiDarkMode = dark;
    console.info(`${this.moduleName} UI theme dark=${dark}`);
    this.applyWindowTheme(this.effectiveColorMode(), this.context.config);
  }

  onConfigurationUpdate(config: Configuration): void {
    super.onConfigurationUpdate(config);
    console.info(`${this.moduleName} config update: colorMode=${config.colorMode} language=${config.language}`);
    this.reportConfiguration(config);
    this.applyWindowTheme(this.effectiveColorMode(config.colorMode), config);
  }

  private effectiveTitleUiScale(config?: Configuration): number {
    const fontScale =
      config?.fontSizeScale !== undefined && config.fontSizeScale > 0
        ? config.fontSizeScale
        : (this.context.config.fontSizeScale !== undefined && this.context.config.fontSizeScale > 0
            ? this.context.config.fontSizeScale
            : 1.0);
    return Math.min(2.5, Math.max(0.75, this.baseUiScale * fontScale));
  }

  private applyDecorButtonStyle(
    mainWindow: window.Window,
    colorMode?: ConfigurationConstant.ColorMode,
    config?: Configuration,
  ): void {
    if (!this.frameless || !this.showSystemTitleButtons) {
      return;
    }
    const uiScale = this.effectiveTitleUiScale(config);
    const decorHeight = Math.min(112, Math.max(37, Math.round(this.baseTitleBarPt * uiScale)));
    try {
      mainWindow.setWindowDecorHeight(decorHeight);
    } catch (_err) {
      // Optional on non-2in1 devices.
    }
    try {
      const style: window.DecorButtonStyle = {
        closeButtonRightMargin: Math.min(22, Math.max(6, Math.round(6 * uiScale))),
        spacingBetweenButtons: Math.min(24, Math.max(8, Math.round(8 * uiScale))),
        buttonBackgroundSize: Math.min(40, Math.max(20, Math.round(24 * uiScale))),
        buttonIconSize: Math.min(24, Math.max(16, Math.round(16 * uiScale))),
      };
      if (colorMode !== undefined) {
        style.colorMode = colorMode;
      }
      mainWindow.setDecorButtonStyle(style);
      console.info(
        `${this.moduleName} decor synced: uiScale=${uiScale.toFixed(2)} decorHeight=${decorHeight} btn=${style.buttonBackgroundSize} icon=${style.buttonIconSize} gap=${style.spacingBetweenButtons} margin=${style.closeButtonRightMargin}`,
      );
    } catch (_err) {
      // Optional on non-2in1 devices.
    }
  }

  private applyWindowTheme(colorMode?: ConfigurationConstant.ColorMode, config?: Configuration): void {
    const stage = this.windowStage;
    if (stage === null) {
      return;
    }
    try {
      const mainWindow = stage.getMainWindowSync();
      const isDark = colorMode === ConfigurationConstant.ColorMode.COLOR_MODE_DARK;
      mainWindow.setWindowBackgroundColor(isDark ? "#1E1E1E" : "#F3F3F3");
      this.applyDecorButtonStyle(mainWindow, colorMode, config);
    } catch (_error) {
      // Ignore if window is not ready yet.
    }
  }

  onForeground(): void {
    super.onForeground();
    this.isForeground = true;
    console.info(`${this.moduleName} onForeground (pendingRestore=${this.pendingRestoreForPrompt})`);
    if (this.pendingRestoreForPrompt) {
      void this.restoreMainWindowForPrompt("onForeground");
    }
  }

  onBackground(): void {
    super.onBackground();
    this.isForeground = false;
    console.info(`${this.moduleName} onBackground (status=${this.currentWindowStatus})`);
  }

  onNewWant(want: Want, launchParam: AbilityConstant.LaunchParam): void {
    super.onNewWant(want, launchParam);
    console.info(`${this.moduleName} onNewWant (pendingRestore=${this.pendingRestoreForPrompt})`);
    this.handleOpenWant(want);
    if (this.pendingRestoreForPrompt) {
      void this.restoreMainWindowForPrompt("onNewWant");
    }
  }

  private handleOpenWant(want: Want | undefined): void {
    const uris = extractFileUrisFromWant(want);
    for (let i = 0; i < uris.length; i++) {
      const uri = uris[i];
      if (activeShellBridge !== null) {
        activeShellBridge.deliverFileUri(uri);
      } else if (!pendingOpenUris.includes(uri)) {
        pendingOpenUris.push(uri);
      }
    }
  }

  /**
   * Holds a system-initiated close (native top-right X, Alt+F4, dock Close, preview X) so eframe
   * runs its standard `WindowEvent::CloseRequested` flow; once allowed, returns `false` immediately.
   * If close is cancelled (e.g. unsaved changes prompt), restores a minimized window to its
   * exact pre-minimize geometry so the user sees the confirmation dialog.
   */
  onPrepareToTerminate(): boolean {
    if (AppStorage.get<boolean>("appClosing") === true) {
      return false;
    }
    console.info(`${this.moduleName} terminate requested by system (sync)`);
    const native = this.getNative() as ShellNative;
    const closedImmediately = native.requestClose();
    if (closedImmediately || AppStorage.get<boolean>("appClosing") === true) {
      AppStorage.setOrCreate("appClosing", true);
      return false;
    }
    this.scheduleRestoreForPrompt();
    return true;
  }

  async onPrepareToTerminateAsync(): Promise<boolean> {
    if (AppStorage.get<boolean>("appClosing") === true) {
      return false;
    }
    console.info(`${this.moduleName} terminate requested by system (async)`);
    const native = this.getNative() as ShellNative;
    const closedImmediately = native.requestClose();
    if (closedImmediately || AppStorage.get<boolean>("appClosing") === true) {
      AppStorage.setOrCreate("appClosing", true);
      return false;
    }
    this.pendingRestoreForPrompt = true;
    await this.restoreMainWindowForPrompt("pre-return");
    // Retry shortly after returning `true` so WMS/SceneBoard has exited its terminate transaction.
    this.schedulePostReturnRestore();
    return true;
  }

  public requestRestoreFromBridge(): void {
    this.scheduleRestoreForPrompt();
  }

  private scheduleRestoreForPrompt(): void {
    this.pendingRestoreForPrompt = true;
    void this.restoreMainWindowForPrompt("sync");
    this.schedulePostReturnRestore();
  }

  private schedulePostReturnRestore(): void {
    setTimeout(() => {
      if (this.pendingRestoreForPrompt) {
        void this.restoreMainWindowForPrompt("post-return-80ms");
      }
    }, 80);
    setTimeout(() => {
      if (this.pendingRestoreForPrompt) {
        void this.restoreMainWindowForPrompt("post-return-300ms");
      }
    }, 300);
  }

  private async restoreMainWindowForPrompt(phase: string): Promise<void> {
    try {
      const mainWindow = this.windowStage !== null
        ? this.windowStage.getMainWindowSync()
        : await window.getLastWindow(this.context);
      const status = mainWindow.getWindowStatus();
      const showing = mainWindow.isWindowShowing();
      console.info(
        `${this.moduleName} restoreMainWindowForPrompt[${phase}]: status=${status} showing=${showing} fg=${this.isForeground} lastVisible=${this.lastVisibleWindowStatus}`,
      );
      if (status !== window.WindowStatusType.MINIMIZE && showing && this.isForeground) {
        this.pendingRestoreForPrompt = false;
        try {
          await mainWindow.showWindow();
        } catch (err) {
          console.warn(`${this.moduleName} [${phase}] showWindow (visible) failed: ${JSON.stringify(err)}`);
        }
        return;
      }

      // 1. Standard 2in1 unminimize (preserves exact pre-minimize floating/maximized state).
      try {
        await mainWindow.restore();
        console.info(`${this.moduleName} [${phase}] mainWindow.restore() resolved`);
      } catch (err) {
        console.warn(`${this.moduleName} [${phase}] mainWindow.restore() failed: ${JSON.stringify(err)}`);
      }

      // 2. If still minimized or ability is still in background, ask AbilityManager to bring our
      //    singleton ability back to foreground, then call restore().
      if (
        mainWindow.getWindowStatus() === window.WindowStatusType.MINIMIZE ||
        !mainWindow.isWindowShowing() ||
        !this.isForeground
      ) {
        try {
          await this.context.startAbility({
            bundleName: this.context.abilityInfo.bundleName,
            abilityName: this.context.abilityInfo.name,
          });
          console.info(`${this.moduleName} [${phase}] startAbility(self) resolved`);
          try {
            await mainWindow.restore();
          } catch (err2) {
            console.warn(`${this.moduleName} [${phase}] post-startAbility restore() failed: ${JSON.stringify(err2)}`);
          }
        } catch (err) {
          console.warn(`${this.moduleName} [${phase}] startAbility(self) failed: ${JSON.stringify(err)}`);
        }
      }

      // 3. Fallback: showWindow() to raise/display.
      if (mainWindow.getWindowStatus() === window.WindowStatusType.MINIMIZE || !mainWindow.isWindowShowing()) {
        try {
          await mainWindow.showWindow();
          console.info(`${this.moduleName} [${phase}] mainWindow.showWindow() resolved`);
        } catch (err) {
          console.warn(`${this.moduleName} [${phase}] mainWindow.showWindow() failed: ${JSON.stringify(err)}`);
        }
      }

      // 4. Last-resort fallback: restore exact pre-minimize window state via maximize() or recover().
      if (mainWindow.getWindowStatus() === window.WindowStatusType.MINIMIZE || !mainWindow.isWindowShowing()) {
        try {
          if (this.lastVisibleWindowStatus === window.WindowStatusType.MAXIMIZE) {
            await mainWindow.maximize(window.MaximizePresentation.EXIT_IMMERSIVE);
            console.info(`${this.moduleName} [${phase}] fallback maximize() resolved`);
          } else {
            await mainWindow.recover();
            console.info(`${this.moduleName} [${phase}] fallback recover() resolved`);
          }
        } catch (err) {
          console.warn(`${this.moduleName} [${phase}] fallback state restore failed: ${JSON.stringify(err)}`);
        }
      }

      const afterStatus = mainWindow.getWindowStatus();
      const afterShowing = mainWindow.isWindowShowing();
      console.info(
        `${this.moduleName} restoreMainWindowForPrompt[${phase}] after: status=${afterStatus} showing=${afterShowing} fg=${this.isForeground}`,
      );
      if (afterStatus !== window.WindowStatusType.MINIMIZE && afterShowing && this.isForeground) {
        this.pendingRestoreForPrompt = false;
      }
    } catch (error) {
      console.warn(`${this.moduleName} restoreMainWindowForPrompt[${phase}] failed: ${JSON.stringify(error)}`);
    }
  }

  private startNativeLifecycle(): void {
    if (this.ownLifecycle !== null) {
      return;
    }
    try {
      const native = this.getNative() as ShellNative;
      this.ownLifecycle = native.init();
      this.ownLifecycle?.windowStageEventCallback?.onAbilityCreate?.("");
      console.info(`${this.moduleName} native loop started by ability`);
    } catch (error) {
      console.error(`${this.moduleName} cannot start native loop: ${String(error)}`);
    }
  }

  async onWindowStageCreate(windowStage: window.WindowStage): Promise<void> {
    this.windowStage = windowStage;
    await super.onWindowStageCreate(windowStage);
    this.ownLifecycle?.windowStageEventCallback?.onWindowStageCreate?.();
    try {
      const mainWindow = windowStage.getMainWindowSync();
      AppStorage.setOrCreate("mainWindow", mainWindow);
    } catch (_error) {
      // Handled inside loadContent callback as well.
    }
    windowStage.loadContent(this.pageRoute, (err) => {
      if (err !== undefined && err !== null && err.code !== 0) {
        console.error(`${this.moduleName} cannot load page ${this.pageRoute}: ${JSON.stringify(err)}`);
        return;
      }
      try {
        const native = this.getNative() as ShellNative;
        const mainWindow = windowStage.getMainWindowSync();
        AppStorage.setOrCreate("mainWindow", mainWindow);
        const mode = this.effectiveColorMode(this.context.config.colorMode);
        const isDark = mode === ConfigurationConstant.ColorMode.COLOR_MODE_DARK;
        mainWindow.setWindowBackgroundColor(isDark ? "#1E1E1E" : "#F3F3F3");
        if (this.frameless) {
          mainWindow.setWindowDecorVisible(false);
          const showBtns = this.showSystemTitleButtons;
          mainWindow.setWindowTitleButtonVisible(showBtns, showBtns, showBtns);
          if (showBtns) {
            this.applyDecorButtonStyle(mainWindow, mode, this.context.config);
            try {
              const rect = mainWindow.getTitleButtonRect();
              native.setTitleButtonRect?.(rect.right, rect.top, rect.width, rect.height);
              console.info(
                `${this.moduleName} initial titleButtonRect: right=${rect.right} top=${rect.top} width=${rect.width} height=${rect.height}`,
              );
            } catch (_err) {
              // Optional before first layout.
            }
            try {
              mainWindow.on("windowTitleButtonRectChange", (rect: window.TitleButtonRect) => {
                native.setTitleButtonRect?.(rect.right, rect.top, rect.width, rect.height);
                console.info(
                  `${this.moduleName} titleButtonRect: right=${rect.right} top=${rect.top} width=${rect.width} height=${rect.height}`,
                );
              });
            } catch (_err) {
              // Optional on non-2in1 devices.
            }
          } else {
            native.setTitleButtonRect?.(0, 0, 0, 0);
          }
        } else {
          native.setTitleButtonRect?.(0, 0, 0, 0);
        }
        try {
          const initialStatus = mainWindow.getWindowStatus();
          this.currentWindowStatus = initialStatus;
          if (
            initialStatus !== window.WindowStatusType.MINIMIZE &&
            initialStatus !== window.WindowStatusType.UNDEFINED
          ) {
            this.lastVisibleWindowStatus = initialStatus;
          }
          mainWindow.on("windowStatusChange", (status: window.WindowStatusType) => {
            this.currentWindowStatus = status;
            if (
              status !== window.WindowStatusType.MINIMIZE &&
              status !== window.WindowStatusType.UNDEFINED
            ) {
              this.lastVisibleWindowStatus = status;
            }
            console.info(
              `${this.moduleName} windowStatusChange: status=${status} lastVisible=${this.lastVisibleWindowStatus}`,
            );
          });
        } catch (_err) {
          // Optional on non-2in1 devices.
        }
        try {
          windowStage.on("windowStageEvent", (event: window.WindowStageEventType) => {
            if (
              this.pendingRestoreForPrompt &&
              (event === window.WindowStageEventType.SHOWN || event === window.WindowStageEventType.ACTIVE) &&
              mainWindow.getWindowStatus() !== window.WindowStatusType.MINIMIZE
            ) {
              this.pendingRestoreForPrompt = false;
            }
          });
        } catch (_err) {
          // Ignore if unavailable.
        }
      } catch (error) {
        console.warn(`${this.moduleName} cannot configure window decoration: ${String(error)}`);
      }
      this.trackWindowGeometry(windowStage);
    });
  }

  private trackWindowGeometry(windowStage: window.WindowStage): void {
    const native = this.getNative() as ShellNative;
    try {
      const mainWindow = windowStage.getMainWindowSync();
      const report = (): void => {
        try {
          const props = mainWindow.getWindowProperties();
          AppStorage.setOrCreate("mainWindowId", props.id);
          native.setWindowGeometry(props.id, props.windowRect.left, props.windowRect.top);
        } catch (_error) {
          // Ignore transient geometry errors before window attach.
        }
      };
      report();
      mainWindow.on("windowRectChange", (data: window.RectChangeOptions) => {
        try {
          const props = mainWindow.getWindowProperties();
          AppStorage.setOrCreate("mainWindowId", props.id);
          native.setWindowGeometry(props.id, data.rect.left, data.rect.top);
        } catch (_error) {
          // Ignore transient geometry errors.
        }
      });
    } catch (error) {
      console.warn(`${this.moduleName} cannot track window geometry: ${String(error)}`);
    }
  }
}

/**
 * Reusable ArkTS page controller: mounts the native `XComponent` into `rootSlot` and drains
 * platform-only requests (window chrome commands, document/picture pickers, printing, URLs).
 */
export class ShellBridge {
  public readonly rootSlot: NodeContent = new NodeContent();
  private readonly native: ShellNative;
  private readonly moduleName: string;
  private readonly openFileFilters?: string[];
  private hostContext: common.UIAbilityContext | null = null;
  private surfaceHosted: boolean = false;
  private closing: boolean = false;
  private readonly uriByHandle: Map<number, string> = new Map();
  private nextFileHandle: number = 1;

  private registerUri(uri: string): number {
    const handle = this.nextFileHandle;
    this.nextFileHandle += 1;
    this.uriByHandle.set(handle, uri);
    return handle;
  }

  constructor(rawNative: ESObject, options: ShellBridgeOptions) {
    this.native = rawNative as ShellNative;
    this.moduleName = options.moduleName;
    this.openFileFilters = options.openFileFilters;
  }

  public start(context: common.UIAbilityContext): void {
    this.hostContext = context;
    activeShellBridge = this;
    AppStorage.setOrCreate("moduleName", this.moduleName);
    AppStorage.setOrCreate("loadMode", "async");
    AppStorage.setOrCreate("appClosing", false);
    try {
      this.native.setTracePath(context.filesDir);
    } catch (_error) {
      // Diagnostics only.
    }
    this.reportTheme();
    try {
      this.native.setRequestHandler(() => {
        this.drainRequests();
      });
    } catch (error) {
      console.error(`${this.moduleName} cannot register request handler: ${String(error)}`);
    }
    this.drainRequests();
    while (pendingOpenUris.length > 0) {
      const queuedUri = pendingOpenUris.shift();
      if (queuedUri !== undefined) {
        this.deliverFileUri(queuedUri);
      }
    }
    // Mount the native XComponent synchronously during aboutToAppear so ArkUI's first paint
    // already hosts the surface (no blank flash frame between splash and app content).
    this.hostSurface();
  }

  public stop(): void {
    if (activeShellBridge === this) {
      activeShellBridge = null;
    }
    try {
      this.native.clearRequestHandler();
    } catch (_error) {
      // Shutting down.
    }
  }

  /**
   * Reads a HarmonyOS document URI or file path through `fileIo`, registers its handle for
   * in-place save (`Ctrl+S`), and delivers it into Rust's `deliverFile` pipeline.
   */
  public deliverFileUri(uri: string): boolean {
    try {
      const file = fs.openSync(uri, fs.OpenMode.READ_ONLY);
      try {
        const size = fs.statSync(file.fd).size;
        const buffer = new ArrayBuffer(size);
        fs.readSync(file.fd, buffer);
        const base64 = new util.Base64Helper().encodeToStringSync(new Uint8Array(buffer));
        const name = this.decodeUriFileName(uri, "opened-file");
        const handle = this.registerUri(uri);
        return this.native.deliverFile(name, base64, handle);
      } finally {
        fs.closeSync(file);
      }
    } catch (error) {
      console.warn(`${this.moduleName} cannot read file URI ${uri}: ${String(error)}`);
      return false;
    }
  }

  /**
   * Handles desktop drag-and-drop of files or images onto the app window (`Column.onDrop`),
   * reading each dropped URI through `fileIo`, registering its handle for in-place `Ctrl+S`,
   * and delivering it into Rust's `deliverFile` pipeline.
   */
  public handleDrop(event: DragEvent): void {
    try {
      const data = event.getData();
      if (data === undefined || data === null) {
        return;
      }
      const records = data.getRecords();
      let delivered = 0;
      for (let i = 0; i < records.length; i++) {
        const record = records[i];
        const fileRecord = record as unifiedDataChannel.File;
        const uri = fileRecord.uri;
        if (uri === undefined || uri === null || uri.length === 0) {
          continue;
        }
        if (this.deliverFileUri(uri)) {
          delivered += 1;
        }
      }
      if (delivered > 0) {
        event.setResult(DragResult.DRAG_SUCCESSFUL);
      }
    } catch (error) {
      console.warn(`${this.moduleName} drop handling failed: ${String(error)}`);
    }
  }

  private reportTheme(): void {
    const context = this.hostContext;
    if (context === null) {
      return;
    }
    try {
      const mode = context.config.colorMode;
      if (
        mode === ConfigurationConstant.ColorMode.COLOR_MODE_DARK ||
        mode === ConfigurationConstant.ColorMode.COLOR_MODE_LIGHT
      ) {
        this.native.setSystemDark(mode === ConfigurationConstant.ColorMode.COLOR_MODE_DARK);
      }
    } catch (_error) {
      // Keep previous scheme.
    }
  }

  private hostSurface(): void {
    if (this.surfaceHosted) {
      return;
    }
    this.surfaceHosted = true;
    try {
      const helper: RenderHelper = {
        exit: (code: number) => {
          if (this.closing) {
            return;
          }
          this.closing = true;
          AppStorage.setOrCreate("appClosing", true);
          console.info(`${this.moduleName} exit ${code}`);
          setTimeout(() => this.closeApplication(), 0);
        },
        createWebview: () => {
          throw new Error(`${this.moduleName} does not host webviews`);
        },
      };
      this.native.render(helper, this.rootSlot);
    } catch (error) {
      console.error(`${this.moduleName} cannot host surface: ${String(error)}`);
    }
  }

  private drainRequests(): void {
    while (true) {
      const request = this.native.takeRequest();
      if (request === 0) {
        return;
      }
      this.dispatchRequest(request);
    }
  }

  private dispatchRequest(request: number): void {
    switch (request) {
      case 1:
        this.windowOperation(0);
        break;
      case 2:
        this.windowOperation(1);
        break;
      case 3:
        this.windowOperation(2);
        break;
      case 4:
        setTimeout(() => this.closeApplication(), 0);
        break;
      case 5:
        this.printPending();
        break;
      case 7:
        this.openFile();
        break;
      case 8:
        this.saveFile();
        break;
      case 9:
        this.pickPicture();
        break;
      case 10:
        this.openUrl(this.native.takeUrl());
        break;
      case 11:
        this.windowOperation(3);
        break;
      case 12:
        this.setWindowTitle(this.native.takeTitle());
        break;
      case 13:
        this.setCursorStyle(this.native.takeCursorStyle());
        break;
      case 14:
        this.pickSaveTarget();
        break;
      case 15:
        this.writeExistingHandle();
        break;
      case 16:
        this.unminimizeWindow();
        break;
      case 17:
        if (this.native.takeUiDark !== undefined) {
          activeShellAbility?.setUiDarkMode(this.native.takeUiDark());
        }
        break;
      case 18:
        void this.fetchText();
        break;
      default:
        break;
    }
  }

  private setCursorStyle(style: number): void {
    const windowId = AppStorage.get<number>("mainWindowId");
    if (windowId === undefined || windowId < 0) {
      return;
    }
    try {
      pointer.setPointerStyle(windowId, style as pointer.PointerStyle).catch((error: Error) => {
        console.warn(`${this.moduleName} setPointerStyle(${style}) failed: ${error.message}`);
      });
    } catch (_error) {
      // Ignore if pointer kit is unavailable on the target.
    }
  }

  private setWindowTitle(title: string): void {
    const context = this.hostContext;
    if (context === null || title.length === 0) {
      return;
    }
    window.getLastWindow(context).then((mainWindow: window.Window) => {
      mainWindow.setWindowTitle(title).catch((error: Error) => {
        console.warn(`${this.moduleName} setWindowTitle failed: ${error.message}`);
      });
    }).catch((error: Error) => {
      console.warn(`${this.moduleName} cannot reach window: ${error.message}`);
    });
  }

  private windowOperation(operation: number): void {
    const context = this.hostContext;
    if (context === null) {
      return;
    }
    window.getLastWindow(context).then((mainWindow: window.Window) => {
      try {
        if (operation === 0) {
          mainWindow.minimize();
        } else if (operation === 1) {
          mainWindow.maximize(window.MaximizePresentation.EXIT_IMMERSIVE);
        } else if (operation === 2) {
          mainWindow.recover();
        } else if (operation === 3) {
          mainWindow.startMoving();
        }
      } catch (error) {
        console.warn(`${this.moduleName} window operation failed: ${String(error)}`);
      }
    }).catch((error: Error) => {
      console.warn(`${this.moduleName} cannot reach window: ${error.message}`);
    });
  }

  private async unminimizeWindow(): Promise<void> {
    if (activeShellAbility !== null) {
      activeShellAbility.requestRestoreFromBridge();
      return;
    }
    const context = this.hostContext;
    if (context === null) {
      return;
    }
    try {
      const stored = AppStorage.get<window.Window>("mainWindow");
      const mainWindow = stored !== undefined ? stored : await window.getLastWindow(context);
      await mainWindow.restore();
    } catch (error) {
      console.warn(`${this.moduleName} unminimizeWindow failed: ${JSON.stringify(error)}`);
    }
  }

  private drainPendingWrites(): void {
    while (this.native.takeWriteHandle() > 0) {
      this.writeExistingHandle();
    }
  }

  private closeApplication(): void {
    this.drainPendingWrites();
    const context = this.hostContext;
    if (context === null) {
      return;
    }
    try {
      context.terminateSelf();
    } catch (error) {
      console.warn(`${this.moduleName} cannot close: ${String(error)}`);
    }
  }

  private decodeUriFileName(uri: string, fallback: string): string {
    const raw = uri.substring(uri.lastIndexOf("/") + 1);
    if (raw.length === 0) {
      return fallback;
    }
    try {
      return decodeURIComponent(raw);
    } catch (_error) {
      return raw;
    }
  }

  private async openFile(): Promise<void> {
    const context = this.hostContext;
    const rawFilters: string = this.native.takeOpenFilters();
    const multiple: boolean = this.native.takeOpenMultiple();
    if (context === null) {
      this.native.deliverFileCancelled();
      return;
    }
    try {
      const documentPicker = new picker.DocumentViewPicker(context);
      const options: picker.DocumentSelectOptions = { maxSelectNumber: multiple ? 32 : 1 };
      if (rawFilters === "*") {
        // Explicit wildcard: omit fileSuffixFilters so every file type (including .zip) is selectable.
      } else if (rawFilters.length > 0) {
        const parsed: string[] = [];
        const parts = rawFilters.split(";");
        for (let i = 0; i < parts.length; i++) {
          const item = parts[i].trim();
          if (item.length > 0) {
            parsed.push(item);
          }
        }
        if (parsed.length > 0) {
          options.fileSuffixFilters = parsed;
        }
      } else if (this.openFileFilters !== undefined && this.openFileFilters.length > 0) {
        options.fileSuffixFilters = this.openFileFilters;
      }
      const uris = await documentPicker.select(options);
      if (uris.length === 0) {
        this.native.deliverFileCancelled();
        return;
      }
      let delivered = 0;
      for (let i = 0; i < uris.length; i++) {
        const uri = uris[i];
        try {
          const file = fs.openSync(uri, fs.OpenMode.READ_ONLY);
          const size = fs.statSync(file.fd).size;
          const buffer = new ArrayBuffer(size);
          fs.readSync(file.fd, buffer);
          fs.closeSync(file);
          const base64 = new util.Base64Helper().encodeToStringSync(new Uint8Array(buffer));
          const name = this.decodeUriFileName(uri, "document");
          const handle = this.registerUri(uri);
          if (this.native.deliverFile(name, base64, handle)) {
            delivered += 1;
          }
        } catch (readErr) {
          console.warn(`${this.moduleName} cannot read picked file ${uri}: ${String(readErr)}`);
        }
      }
      if (delivered === 0) {
        this.native.deliverFileCancelled();
      }
    } catch (error) {
      this.native.deliverFileCancelled();
      console.warn(`${this.moduleName} cannot open file: ${String(error)}`);
    }
  }

  private async pickSaveTarget(): Promise<void> {
    const context = this.hostContext;
    const name: string = this.native.takeSavePickName();
    const rawExts: string = this.native.takeSavePickExtensions();
    if (context === null || name.length === 0) {
      this.native.deliverSavePick(0, "");
      return;
    }
    try {
      const documentPicker = new picker.DocumentViewPicker(context);
      const saveOptions: picker.DocumentSaveOptions = { newFileNames: [name] };
      const choices: string[] = [];
      if (rawExts.length > 0) {
        const parts = rawExts.split(",");
        for (let i = 0; i < parts.length; i++) {
          const item = parts[i].trim();
          if (item.length > 0) {
            choices.push(item);
          }
        }
      }
      if (choices.length === 0) {
        const dot = name.lastIndexOf(".");
        if (dot > 0 && dot < name.length - 1) {
          choices.push(name.substring(dot).toLowerCase());
        }
      }
      if (choices.length > 0) {
        saveOptions.fileSuffixChoices = choices;
      }
      const uris = await documentPicker.save(saveOptions);
      if (uris.length === 0) {
        this.native.deliverSavePick(0, "");
        return;
      }
      const uri = uris[0];
      const savedName = this.decodeUriFileName(uri, name);
      const handle = this.registerUri(uri);
      this.native.deliverSavePick(handle, savedName);
    } catch (error) {
      this.native.deliverSavePick(0, "");
      console.warn(`${this.moduleName} cannot pick save target: ${String(error)}`);
    }
  }

  private writeExistingHandle(): void {
    const handle: number = this.native.takeWriteHandle();
    const base64: string = this.native.takeWriteBase64();
    if (handle <= 0 || base64.length === 0) {
      return;
    }
    const uri = this.uriByHandle.get(handle);
    if (uri === undefined) {
      console.warn(`${this.moduleName} unknown URI handle ${handle}`);
      return;
    }
    try {
      const bytes = new util.Base64Helper().decodeSync(base64);
      const file = fs.openSync(uri, fs.OpenMode.WRITE_ONLY | fs.OpenMode.CREATE | fs.OpenMode.TRUNC);
      fs.writeSync(file.fd, bytes.buffer as ArrayBuffer);
      fs.closeSync(file);
    } catch (error) {
      console.warn(`${this.moduleName} cannot overwrite handle ${handle}: ${String(error)}`);
    }
  }

  private async saveFile(): Promise<void> {
    const context = this.hostContext;
    if (context === null) {
      return;
    }
    try {
      const name: string = this.native.takeSaveName();
      const base64: string = this.native.takeSaveBase64();
      if (base64.length === 0) {
        return;
      }
      const documentPicker = new picker.DocumentViewPicker(context);
      const saveOptions: picker.DocumentSaveOptions = { newFileNames: [name] };
      const dot = name.lastIndexOf(".");
      if (dot > 0 && dot < name.length - 1) {
        const ext = name.substring(dot).toLowerCase();
        saveOptions.fileSuffixChoices = [ext];
      }
      const uris = await documentPicker.save(saveOptions);
      if (uris.length === 0) {
        this.native.saveFinished(false);
        return;
      }
      const bytes = new util.Base64Helper().decodeSync(base64);
      const file = fs.openSync(uris[0], fs.OpenMode.WRITE_ONLY | fs.OpenMode.CREATE | fs.OpenMode.TRUNC);
      fs.writeSync(file.fd, bytes.buffer as ArrayBuffer);
      fs.closeSync(file);
      const savedName = this.decodeUriFileName(uris[0], name);
      const handle = this.registerUri(uris[0]);
      this.native.saveFinished(true, savedName, handle);
    } catch (error) {
      this.native.saveFinished(false);
      console.warn(`${this.moduleName} cannot save file: ${String(error)}`);
    }
  }

  private openUrl(url: string): void {
    const context = this.hostContext;
    if (context === null || url.length === 0) {
      return;
    }
    try {
      if (url.startsWith("/") || url.startsWith("file://")) {
        let localPath = url;
        if (localPath.startsWith("file://")) {
          let rest = localPath.substring(7);
          if (rest.toLowerCase().startsWith("localhost/")) {
            rest = rest.substring(9);
          } else if (rest.startsWith("//")) {
            rest = rest.substring(1);
          }
          try {
            localPath = decodeURIComponent(rest);
          } catch (_err) {
            localPath = rest;
          }
          if (!localPath.startsWith("/")) {
            localPath = `/${localPath}`;
          }
        }
        const uri = fileUri.getUriFromPath(localPath);
        context.startAbility({
          action: "ohos.want.action.viewData",
          uri: uri,
          flags: wantConstant.Flags.FLAG_AUTH_READ_URI_PERMISSION,
        });
      } else {
        context.startAbility({
          action: "ohos.want.action.viewData",
          entities: ["entity.system.browsable"],
          uri: url,
        });
      }
    } catch (error) {
      console.warn(`${this.moduleName} cannot open ${url}: ${String(error)}`);
    }
  }

  private async fetchText(): Promise<void> {
    if (this.native.takeHostFetchRequest === undefined || this.native.deliverHostFetchResult === undefined) {
      return;
    }
    const raw = this.native.takeHostFetchRequest();
    if (raw.length === 0) {
      return;
    }
    const sep = raw.indexOf("\t");
    if (sep <= 0) {
      return;
    }
    const id = parseInt(raw.substring(0, sep), 10);
    const url = raw.substring(sep + 1);
    if (Number.isNaN(id) || id <= 0) {
      return;
    }
    if (!url.startsWith("https://") && !url.startsWith("http://127.0.0.1:")) {
      this.native.deliverHostFetchResult(id, false, "only HTTPS or loopback requests are allowed");
      return;
    }
    const req = http.createHttp();
    try {
      const response: http.HttpResponse = await req.request(url, {
        method: http.RequestMethod.GET,
        expectDataType: http.HttpDataType.STRING,
        connectTimeout: 15000,
        readTimeout: 20000,
        maxLimit: 2 * 1024 * 1024,
        header: {
          "Accept": "application/json",
          "User-Agent": "Harbor-Craft/1.0",
        },
      });
      const code = response.responseCode;
      if (code === 200) {
        const body: string = typeof response.result === "string"
          ? (response.result as string)
          : String(response.result ?? "");
        this.native.deliverHostFetchResult(id, true, body);
      } else {
        this.native.deliverHostFetchResult(id, false, `HTTP ${code}`);
      }
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      this.native.deliverHostFetchResult(id, false, msg);
    } finally {
      try {
        req.destroy();
      } catch (_destroyErr) {
        // Ignore cleanup errors.
      }
    }
  }

  private async pickPicture(): Promise<void> {
    const context = this.hostContext;
    if (context === null) {
      this.native.deliverPictureCancelled();
      return;
    }
    try {
      const documentPicker = new picker.DocumentViewPicker(context);
      const uris: string[] = await documentPicker.select({
        maxSelectNumber: 1,
        fileSuffixFilters: ["Images (.png, .jpg, .jpeg, .bmp, .gif, .webp, .svg)|.png,.jpg,.jpeg,.bmp,.gif,.webp,.svg"],
      });
      if (uris.length === 0) {
        this.native.deliverPictureCancelled();
        return;
      }
      const uri: string = uris[0];
      const file = fs.openSync(uri, fs.OpenMode.READ_ONLY);
      const size = fs.statSync(file.fd).size;
      const buffer = new ArrayBuffer(size);
      fs.readSync(file.fd, buffer);
      fs.closeSync(file);
      const base64 = new util.Base64Helper().encodeToStringSync(new Uint8Array(buffer));
      const name = this.decodeUriFileName(uri, "picture");
      this.native.deliverPicture(name, base64);
    } catch (error) {
      this.native.deliverPictureCancelled();
      console.warn(`${this.moduleName} cannot read picture: ${String(error)}`);
    }
  }

  private printPending(): void {
    const context = this.hostContext;
    if (context === null) {
      return;
    }
    const base64: string = this.native.takePrintBase64();
    if (base64.length === 0) {
      return;
    }
    try {
      const bytes = new util.Base64Helper().decodeSync(base64);
      const path = `${context.cacheDir}/${this.moduleName}-print.pdf`;
      const file = fs.openSync(path, fs.OpenMode.CREATE | fs.OpenMode.READ_WRITE | fs.OpenMode.TRUNC);
      fs.writeSync(file.fd, bytes.buffer as ArrayBuffer);
      fs.closeSync(file);
      print.print([`file://${path}`], context).then((printTask: print.PrintTask) => {
        printTask.on("succeed", () => {
          console.info(`${this.moduleName} print job finished`);
        });
        printTask.on("fail", () => {
          console.warn(`${this.moduleName} print job failed`);
        });
      });
    } catch (error) {
      console.warn(`${this.moduleName} cannot print: ${String(error)}`);
    }
  }
}
