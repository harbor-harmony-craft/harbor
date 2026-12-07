import { common } from "@kit.AbilityKit";
import native from "libvectorcraft_ohos.so";
import { SHELL_DROP_TYPES, ShellBridge } from "../shell/ShellHost";

/** VectorCraft page: hosts the shared ShellBridge surface with presentation open-file filters. */
@Entry
@Component
struct VectorCraftPage {
  private readonly bridge: ShellBridge = new ShellBridge(native as ESObject, {
    moduleName: "vectorcraft_ohos",
    openFileFilters: [],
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
    .id("vectorcraft-root")
    .width("100%")
    .height("100%")
    .backgroundColor($r("app.color.start_window_background"))
    .allowDrop(SHELL_DROP_TYPES)
    .onDrop((event: DragEvent) => {
      this.bridge.handleDrop(event);
    })
  }
}
