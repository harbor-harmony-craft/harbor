import native from "libphotocraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** PhotoCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class PhotoCraftAbility extends ShellAbility {
  public moduleName: string = "photocraft_ohos";
  protected pageRoute: string = "pages/PhotoCraft";

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
