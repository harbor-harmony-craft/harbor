import native from "libtexturecraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** TextureCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class TextureCraftAbility extends ShellAbility {
  public moduleName: string = "texturecraft_ohos";
  protected pageRoute: string = "pages/TextureCraft";
  protected frameless: boolean = true;
  protected baseUiScale: number = 1.25;
  protected baseTitleBarPt: number = 32;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
