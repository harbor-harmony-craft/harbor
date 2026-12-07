import native from "libanicraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** AniCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class AniCraftAbility extends ShellAbility {
  public moduleName: string = "anicraft_ohos";
  protected pageRoute: string = "pages/AniCraft";
  protected baseUiScale: number = 1.25;
  protected baseTitleBarPt: number = 40;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
