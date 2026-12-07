import { common } from "@kit.AbilityKit";
import native from "libdeckcraft_ohos.so";
import { SHELL_DROP_TYPES, ShellBridge } from "../shell/ShellHost";

/** DeckCraft page: hosts the shared ShellBridge surface with presentation open-file filters. */
@Entry
@Component
struct DeckCraftPage {
  private readonly bridge: ShellBridge = new ShellBridge(native as ESObject, {
    moduleName: "deckcraft_ohos",
    openFileFilters: ["Presentations (.pptx, .potx, .ppsx, .ppt, .deckcraft)|.pptx,.potx,.ppsx,.ppt,.deckcraft"],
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
    .id("deckcraft-root")
    .width("100%")
    .height("100%")
    .backgroundColor($r("app.color.start_window_background"))
    .allowDrop(SHELL_DROP_TYPES)
    .onDrop((event: DragEvent) => {
      this.bridge.handleDrop(event);
    })
  }
}
