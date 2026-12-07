import native from "libmaterialcraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** MaterialCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class MaterialCraftAbility extends ShellAbility {
  public moduleName: string = "materialcraft_ohos";
  protected pageRoute: string = "pages/MaterialCraft";
  protected baseUiScale: number = 1.25;
  protected baseTitleBarPt: number = 40;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
