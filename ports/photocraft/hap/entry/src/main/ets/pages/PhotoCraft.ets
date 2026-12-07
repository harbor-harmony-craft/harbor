import { common } from "@kit.AbilityKit";
import native from "libphotocraft_ohos.so";
import { SHELL_DROP_TYPES, ShellBridge } from "../shell/ShellHost";

/** PhotoCraft page: hosts the shared ShellBridge surface with image & project file filters. */
@Entry
@Component
struct PhotoCraftPage {
  private readonly bridge: ShellBridge = new ShellBridge(native as ESObject, {
    moduleName: "photocraft_ohos",
    openFileFilters: [
      "Images & Projects (.pcraft, .psd, .png, .jpg, .webp, .tiff, .svg, .pdf)|.pcraft,.psd,.psb,.png,.jpg,.jpeg,.webp,.tif,.tiff,.bmp,.gif,.svg,.pdf,.heic,.avif",
    ],
  });

  aboutToAppear(): void {
    const context = this.getUIContext().getHostContext() as common.UIAbilityContext;
    this.bridge.start(context);
  }

  aboutToDisappear(): void {
    this.bridge.stop();
  }

  build() {
    Column() {
      ContentSlot(this.bridge.rootSlot)
    }
    .id("photocraft-root")
    .width("100%")
    .height("100%")
    .backgroundColor($r("app.color.start_window_background"))
    .allowDrop(SHELL_DROP_TYPES)
    .onDrop((event: DragEvent) => {
      this.bridge.handleDrop(event);
    })
  }
}
