import native from "libfilmcraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** FilmCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class FilmCraftAbility extends ShellAbility {
  public moduleName: string = "filmcraft_ohos";
  protected pageRoute: string = "pages/FilmCraft";
  protected frameless: boolean = false;
  protected baseUiScale: number = 1.0;
  protected baseTitleBarPt: number = 38;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
