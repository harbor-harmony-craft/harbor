import { common } from "@kit.AbilityKit";
import native from "libgridcraft_ohos.so";
import { SHELL_DROP_TYPES, ShellBridge } from "../shell/ShellHost";

/** GridCraft page: hosts the shared ShellBridge surface with spreadsheet open-file filters. */
@Entry
@Component
struct GridCraftPage {
  private readonly bridge: ShellBridge = new ShellBridge(native as ESObject, {
    moduleName: "gridcraft_ohos",
    openFileFilters: ["Spreadsheets (.xlsx, .xls, .csv, .tsv, .ods)|.xlsx,.xls,.csv,.tsv,.ods"],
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
    .id("gridcraft-root")
    .width("100%")
    .height("100%")
    .backgroundColor($r("app.color.start_window_background"))
    .allowDrop(SHELL_DROP_TYPES)
    .onDrop((event: DragEvent) => {
      this.bridge.handleDrop(event);
    })
  }
}
