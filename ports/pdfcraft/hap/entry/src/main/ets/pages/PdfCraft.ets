import { common } from "@kit.AbilityKit";
import native from "libpdfcraft_ohos.so";
import { SHELL_DROP_TYPES, ShellBridge } from "../shell/ShellHost";

/** PdfCraft page: hosts the shared ShellBridge surface with PDF and image open-file filters. */
@Entry
@Component
struct PdfCraftPage {
  private readonly bridge: ShellBridge = new ShellBridge(native as ESObject, {
    moduleName: "pdfcraft_ohos",
    openFileFilters: ["PDF Documents (.pdf)|.pdf", "Images (.png, .jpg, .jpeg, .webp, .tiff)|.png,.jpg,.jpeg,.webp,.tiff"],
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
    .id("pdfcraft-root")
    .width("100%")
    .height("100%")
    .backgroundColor($r("app.color.start_window_background"))
    .allowDrop(SHELL_DROP_TYPES)
    .onDrop((event: DragEvent) => {
      this.bridge.handleDrop(event);
    })
  }
}
