import native from "libdeckcraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** DeckCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class DeckCraftAbility extends ShellAbility {
  public moduleName: string = "deckcraft_ohos";
  protected pageRoute: string = "pages/DeckCraft";
  protected baseUiScale: number = 1.0;
  protected baseTitleBarPt: number = 38;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
