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

const MAX_VISIBLE_NAMES = 6;

/**
 * Hard confirm for bulk-deleting tasks together with their downloaded files.
 *
 * Bulk metadata-only removal is handled by an undoable soft-delete flow (see
 * AppShell `softDeleteBulk`); this dialog is only shown when the user
 * explicitly chooses to delete files from disk for the whole selection.
 */
export function BulkDeleteDialog({
  tasks,
  open,
  onOpenChange,
  onDelete,
}: {
  tasks: Task[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onDelete: () => void;
}) {
  const { t } = useTranslation();
  // The backend treats an unreadable setting as on, so the copy does too.
  const deleteToTrash = useSettingsStore((s) => s.settings?.deleteToTrash ?? true);

  const visibleNames = tasks.slice(0, MAX_VISIBLE_NAMES);
  const remainingCount = tasks.length - MAX_VISIBLE_NAMES;
  // Finished files honour the trash setting; unfinished downloads never do, so
  // the two costs are stated separately instead of one blanket "permanently".
  let finishedBytes = 0;
  let unfinishedBytes = 0;
  for (const task of tasks) {
    if (task.status === "completed") finishedBytes += task.downloadedBytes;
    else unfinishedBytes += task.downloadedBytes;
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent role="alertdialog">
        <DialogHeader>
          <DialogTitle>{t("deleteDialog.bulkFilesTitle", { count: tasks.length })}</DialogTitle>
        </DialogHeader>
        <DialogBody className="space-y-3 py-4">
          <DialogDescription className="text-sm text-text-secondary">
            {t("deleteDialog.bulkFilesDescription", { count: tasks.length })}
          </DialogDescription>

          {tasks.length > 0 ? (
            <ul className="max-h-36 space-y-0.5 overflow-y-auto overscroll-contain rounded-md border border-border-subtle bg-surface-root px-3 py-2">
              {visibleNames.map((task) => (
                <li key={task.id} className="flex items-center gap-2 py-0.5 text-sm">
                  <span className="truncate text-text-primary" title={task.fileName}>
                    {task.fileName}
                  </span>
                </li>
              ))}
              {remainingCount > 0 ? (
                <li className="py-0.5 text-xs text-text-muted">
                  {t("deleteDialog.bulkMore", { count: remainingCount })}
                </li>
              ) : null}
            </ul>
          ) : null}
          {finishedBytes > 0 ? (
            <p className={deleteToTrash ? "text-sm text-text-secondary" : "text-sm text-text-primary"}>
              {t(deleteToTrash ? "deleteDialog.bulkFinishedTrash" : "deleteDialog.bulkFinishedPermanent", {
                bytes: formatBytes(finishedBytes),
              })}
            </p>
          ) : null}
          {unfinishedBytes > 0 ? (
            <p className="text-sm text-text-primary">
              {t("deleteDialog.bulkPartialPermanent", { bytes: formatBytes(unfinishedBytes) })}
            </p>
          ) : null}
        </DialogBody>
        <DialogFooter>
          <Button type="button" variant="ghost" className="w-full sm:w-auto" onClick={() => onOpenChange(false)}>
            {t("deleteDialog.cancel")}
          </Button>
          <Button type="button" variant="danger" className="w-full sm:w-auto" onClick={onDelete}>
            {t("deleteDialog.bulkFilesConfirm", { count: tasks.length })}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
