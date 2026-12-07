import native from "liblightcraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** LightCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class LightCraftAbility extends ShellAbility {
  public moduleName: string = "lightcraft_ohos";
  protected pageRoute: string = "pages/LightCraft";
  protected frameless: boolean = false;
  protected baseUiScale: number = 1.25;
  protected baseTitleBarPt: number = 42;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
