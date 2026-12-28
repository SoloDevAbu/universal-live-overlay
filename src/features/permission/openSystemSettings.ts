import type { SystemPermission } from "@/ipc/bindings/SystemPermission";
import { openPermissionSettings } from "@/ipc/commands";
import { describeError } from "@/lib/errors";
import { showToast } from "@/stores/toasts";

/** Opens the page of System Settings for a permission, or says that it did not open. */
export async function openSystemSettings(permission: SystemPermission): Promise<void> {
  try {
    await openPermissionSettings(permission);
  } catch (error) {
    showToast({
      tone: "error",
      title: "System Settings could not be opened",
      description: describeError(error, "Open System Settings by hand."),
    });
  }
}
