import native from "libeffectcraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** EffectCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class EffectCraftAbility extends ShellAbility {
  public moduleName: string = "effectcraft_ohos";
  protected pageRoute: string = "pages/EffectCraft";
  protected baseUiScale: number = 1.25;
  protected baseTitleBarPt: number = 40;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
