import native from "libpdfcraft_ohos.so";
import { ShellAbility } from "../shell/ShellHost";

/** PdfCraft UIAbility: delegates all HarmonyOS lifecycle, chrome, and close handling to ShellAbility. */
export default class PdfCraftAbility extends ShellAbility {
  public moduleName: string = "pdfcraft_ohos";
  protected pageRoute: string = "pages/PdfCraft";
  protected baseUiScale: number = 1.0;
  protected baseTitleBarPt: number = 38;

  protected getNative(): ESObject {
    return native as ESObject;
  }
}
