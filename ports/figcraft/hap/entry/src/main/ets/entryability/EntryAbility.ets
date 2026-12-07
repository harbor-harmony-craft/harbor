import native from "libfigcraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** FigCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class FigCraftAbility extends ShellAbility {
  public moduleName: string = "figcraft_ohos";
  protected pageRoute: string = "pages/FigCraft";
  protected baseUiScale: number = 1.25;
  protected baseTitleBarPt: number = 40;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
