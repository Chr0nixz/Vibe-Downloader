import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { formatBytes } from "@/lib/utils";
import { useSettingsStore } from "@/stores/settings-store";
import type { Task } from "@/types/task";

/**
 * Says where this task's bytes go. It mirrors the backend's split: a finished
 * file honours the delete-to-trash setting, but an unfinished download's
 * temporary files are always deleted permanently (`commands/tasks/deletion.rs`).
 */
function deleteFilesMessage(task: Task, deleteToTrash: boolean, t: TFunction): string {
  const name = task.fileName;
  const bytes = formatBytes(task.downloadedBytes);
  if (task.status !== "completed") {
    return task.downloadedBytes > 0
      ? t("deleteDialog.filesMessagePartial", { name, bytes })
      : t("deleteDialog.filesMessageNoData", { name });
  }
  return deleteToTrash
    ? t("deleteDialog.filesMessageTrash", { name, bytes })
    : t("deleteDialog.filesMessageWithName", { name, bytes });
}

/**
 * Hard confirm for deleting a task together with its downloaded files.
 *
 * Metadata-only removal is handled by an undoable soft-delete flow (see
 * AppShell `softDelete`); this dialog is only shown when the user explicitly
 * chooses to delete files from disk, which is not undoable from the app and
 * therefore still warrants a confirm.
 */
export function DeleteTaskDialog({
  task,
  open,
  onOpenChange,
  onDelete,
}: {
  task: Task | null;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onDelete: () => void;
}) {
  const { t } = useTranslation();
  // The backend treats an unreadable setting as on, so the copy does too.
  const deleteToTrash = useSettingsStore((s) => s.settings?.deleteToTrash ?? true);

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent role="alertdialog">
        <DialogHeader>
          <DialogTitle>{t("deleteDialog.filesTitle")}</DialogTitle>
        </DialogHeader>
        <DialogBody className="py-4">
          <DialogDescription className="text-sm text-text-secondary">
            {task ? deleteFilesMessage(task, deleteToTrash, t) : t("deleteDialog.filesMessageGeneric")}
          </DialogDescription>
        </DialogBody>
        <DialogFooter>
          <Button type="button" variant="ghost" className="w-full sm:w-auto" onClick={() => onOpenChange(false)}>
            {t("deleteDialog.cancel")}
          </Button>
          <Button type="button" variant="danger" className="w-full sm:w-auto" onClick={onDelete}>
            {t("deleteDialog.filesConfirm")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
