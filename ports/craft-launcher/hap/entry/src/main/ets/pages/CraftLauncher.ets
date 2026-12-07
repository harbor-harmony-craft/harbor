import { common } from "@kit.AbilityKit";
import { http } from "@kit.NetworkKit";
import native from "libcraft_launcher_ohos.so";
import { HostWorker, LauncherNative } from "../host/Host";
import { SHELL_DROP_TYPES, ShellBridge } from "../shell/ShellHost";

/** Craft Launcher page: hosts ShellBridge alongside the ArkTS HostWorker for feeds, downloads, and installs. */
@Entry
@Component
struct CraftLauncherPage {
  private readonly bridge: ShellBridge = new ShellBridge(native as ESObject, {
    moduleName: "craft_launcher_ohos",
    openFileFilters: [],
  });
  private readonly launcherNative: LauncherNative = native as ESObject as LauncherNative;
  private host: HostWorker | undefined = undefined;
  private pumpTimer: number = 0;

  aboutToAppear(): void {
    const context = this.getUIContext().getHostContext() as common.UIAbilityContext;
    this.bridge.start(context);
    this.host = new HostWorker(context, native as ESObject);
    this.host.pump();
    this.pumpTimer = setInterval(() => {
      this.host?.pump();
      this.loadPictures();
    }, 50);
  }

  aboutToDisappear(): void {
    if (this.pumpTimer !== 0) {
      clearInterval(this.pumpTimer);
      this.pumpTimer = 0;
    }
    this.bridge.stop();
  }

  private loadPictures(): void {
    for (let i = 0; i < 3; i++) {
      const request: string = this.launcherNative.takeFetchRequest();
      if (request.length === 0) {
        return;
      }
      const fields = request.split("\t");
      if (fields.length < 4) {
        continue;
      }
      const id = Number.parseInt(fields[0], 10);
      if (!Number.isNaN(id)) {
        this.downloadPicture(id, fields[3]);
      }
    }
  }

  private downloadPicture(id: number, url: string): void {
    if (!url.startsWith("https://raw.githubusercontent.com/storytold/craft-launcher-assets/")) {
      this.launcherNative.screenshotFailed(id);
      return;
    }
    const request = http.createHttp();
    request
      .request(url, {
        method: http.RequestMethod.GET,
        expectDataType: http.HttpDataType.ARRAY_BUFFER,
        connectTimeout: 15000,
        readTimeout: 20000,
      })
      .then((response: http.HttpResponse) => {
        const data = response.result;
        if (response.responseCode === 200 && data instanceof ArrayBuffer && data.byteLength > 0) {
          this.launcherNative.screenshotResult(id, new Uint8Array(data));
        } else {
          this.launcherNative.screenshotFailed(id);
        }
        request.destroy();
      })
      .catch((error: Error) => {
        console.warn(`Unable to download screenshot ${url}: ${error.message}`);
        this.launcherNative.screenshotFailed(id);
        request.destroy();
      });
  }

  build() {
    Column() {
      ContentSlot(this.bridge.rootSlot)
    }
    .id("craft-launcher-root")
    .width("100%")
    .height("100%")
    .backgroundColor($r("app.color.start_window_background"))
    .allowDrop(SHELL_DROP_TYPES)
    .onDrop((event: DragEvent) => {
      this.bridge.handleDrop(event);
    })
  }
}
