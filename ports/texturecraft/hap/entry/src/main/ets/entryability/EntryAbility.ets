import native from "libtexturecraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** TextureCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class TextureCraftAbility extends ShellAbility {
  public moduleName: string = "texturecraft_ohos";
  protected pageRoute: string = "pages/TextureCraft";
  protected frameless: boolean = false;
  protected baseUiScale: number = 1.25;
  protected baseTitleBarPt: number = 40;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
