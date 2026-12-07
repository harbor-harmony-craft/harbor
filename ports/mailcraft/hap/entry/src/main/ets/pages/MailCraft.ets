import { common } from "@kit.AbilityKit";
import native from "libmailcraft_ohos.so";
import { SHELL_DROP_TYPES, ShellBridge } from "../shell/ShellHost";

/** MailCraft page: hosts the shared ShellBridge surface for attachments, backups, and mail files. */
@Entry
@Component
struct MailCraftPage {
  private readonly bridge: ShellBridge = new ShellBridge(native as ESObject, {
    moduleName: "mailcraft_ohos",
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
    .id("mailcraft-root")
    .width("100%")
    .height("100%")
    .backgroundColor($r("app.color.start_window_background"))
    .allowDrop(SHELL_DROP_TYPES)
    .onDrop((event: DragEvent) => {
      this.bridge.handleDrop(event);
    })
  }
}
