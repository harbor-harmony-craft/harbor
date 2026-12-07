import { common } from "@kit.AbilityKit";
import native from "libwordcraft_ohos.so";
import { SHELL_DROP_TYPES, ShellBridge } from "../shell/ShellHost";

/** WordCraft page: hosts the shared ShellBridge surface with document open-file filters. */
@Entry
@Component
struct WordCraftPage {
  private readonly bridge: ShellBridge = new ShellBridge(native as ESObject, {
    moduleName: "wordcraft_ohos",
    openFileFilters: ["Documents (.docx, .doc, .odt, .rtf, .md, .html, .txt)|.docx,.doc,.odt,.rtf,.md,.html,.txt"],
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
    .id("wordcraft-root")
    .width("100%")
    .height("100%")
    .backgroundColor($r("app.color.start_window_background"))
    .allowDrop(SHELL_DROP_TYPES)
    .onDrop((event: DragEvent) => {
      this.bridge.handleDrop(event);
    })
  }
}
