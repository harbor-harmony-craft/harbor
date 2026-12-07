import native from "libcadcraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** CADCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class CADCraftAbility extends ShellAbility {
  public moduleName: string = "cadcraft_ohos";
  protected pageRoute: string = "pages/CADCraft";
  protected frameless: boolean = false;
  protected baseUiScale: number = 1.25;
  protected baseTitleBarPt: number = 40;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
