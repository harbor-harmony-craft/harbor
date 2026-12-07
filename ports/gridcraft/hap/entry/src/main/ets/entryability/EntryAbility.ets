import native from "libgridcraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** GridCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class GridCraftAbility extends ShellAbility {
  public moduleName: string = "gridcraft_ohos";
  protected pageRoute: string = "pages/GridCraft";
  protected baseTitleBarPt: number = 38;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
