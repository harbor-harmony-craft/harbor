import { AbilityConstant, abilityAccessCtrl, Want } from "@kit.AbilityKit";
import native from "libcraft_launcher_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** Craft Launcher UIAbility: delegates HarmonyOS lifecycle, theme, and close handling to ShellAbility. */
export default class CraftLauncherAbility extends ShellAbility {
  public moduleName: string = "craft_launcher_ohos";
  protected pageRoute: string = "pages/CraftLauncher";
  protected frameless: boolean = false;

  protected getNative(): ESObject {
    return native as ESObject;
  }

  async onCreate(want: Want, launchParam: AbilityConstant.LaunchParam): Promise<void> {
    await super.onCreate(want, launchParam);
    abilityAccessCtrl
      .createAtManager()
      .requestPermissionsFromUser(this.context, ["ohos.permission.READ_WRITE_DOWNLOAD_DIRECTORY"])
      .then((result) => {
        console.info(`craft-launcher download permission: ${JSON.stringify(result.authResults)}`);
      })
      .catch((error: Error) => {
        console.warn(`craft-launcher download permission failed: ${error.message}`);
      });
  }
}
