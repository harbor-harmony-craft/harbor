import native from "libcraft_launcher_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** Craft Launcher UIAbility: delegates HarmonyOS lifecycle, theme, and close handling to ShellAbility. */
export default class CraftLauncherAbility extends ShellAbility {
  public moduleName: string = "craft_launcher_ohos";
  protected pageRoute: string = "pages/CraftLauncher";
  protected frameless: boolean = true;
  protected baseTitleBarPt: number = 48;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
