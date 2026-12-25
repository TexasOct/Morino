import { AddProjectModal } from "@/projects/AddProjectModal";
import { ArchiveModal } from "@/projects/ArchiveModal";
import { ProjectActionModal } from "@/projects/ProjectActionModal";

/** Host Shell modals composed from project/archive lifecycle dialogs. */
export function ShellModals() {
  return (
    <>
      <AddProjectModal />
      <ArchiveModal />
      <ProjectActionModal />
    </>
  );
}
