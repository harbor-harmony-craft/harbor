import native from "libwordcraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** WordCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class WordCraftAbility extends ShellAbility {
  public moduleName: string = "wordcraft_ohos";
  protected pageRoute: string = "pages/WordCraft";

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
