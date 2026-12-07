import native from "libdesigncraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** DesignCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class DesignCraftAbility extends ShellAbility {
  public moduleName: string = "designcraft_ohos";
  protected pageRoute: string = "pages/DesignCraft";
  protected baseUiScale: number = 1.25;
  protected baseTitleBarPt: number = 32;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
