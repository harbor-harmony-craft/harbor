import native from "libvectorcraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** VectorCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class VectorCraftAbility extends ShellAbility {
  public moduleName: string = "vectorcraft_ohos";
  protected pageRoute: string = "pages/VectorCraft";
  protected baseUiScale: number = 1.25;
  protected baseTitleBarPt: number = 32;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
