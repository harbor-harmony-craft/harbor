import native from "libmailcraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** MailCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class MailCraftAbility extends ShellAbility {
  public moduleName: string = "mailcraft_ohos";
  protected pageRoute: string = "pages/MailCraft";
  /** Single unified frameless title bar with HarmonyOS's native top-right min/max/close buttons overlaid. */
  protected frameless: boolean = true;
  protected showSystemTitleButtons: boolean = true;
  protected baseTitleBarPt: number = 36;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
