import { common } from "@kit.AbilityKit";
import native from "libmaterialcraft_ohos.so";
import { SHELL_DROP_TYPES, ShellBridge } from "../shell/ShellHost";

/** MaterialCraft page: hosts the shared ShellBridge surface with presentation open-file filters. */
@Entry
@Component
struct MaterialCraftPage {
  private readonly bridge: ShellBridge = new ShellBridge(native as ESObject, {
    moduleName: "materialcraft_ohos",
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
    .id("materialcraft-root")
    .width("100%")
    .height("100%")
    .backgroundColor($r("app.color.start_window_background"))
    .allowDrop(SHELL_DROP_TYPES)
    .onDrop((event: DragEvent) => {
      this.bridge.handleDrop(event);
    })
  }
}
