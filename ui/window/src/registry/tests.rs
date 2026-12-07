use octarium_i18n::message::MessageId;

use super::*;

struct Example;

impl Page for Example {
    const DESCRIPTOR: PageDescriptor = PageDescriptor {
        id: PageId("example/drawer"),
        title: MessageId::FilePanelHeading,
        icon: "file-text",
    };

    fn mount(self) -> AnyElement {
        panic!("metadata lookup must not mount the page")
    }
}

#[test]
fn registration_is_lazy_and_ids_are_unique_across_surfaces() {
    let mut pages = Registry::default();
    let id = Example::DESCRIPTOR.id;
    pages.register(Surface::Drawer, || Example).unwrap();
    assert_eq!(
        pages.register(Surface::Dock, || Example),
        Err(DuplicatePage(id))
    );
    assert_eq!(
        pages.descriptor(Surface::Drawer, id),
        Some(Example::DESCRIPTOR)
    );
    assert!(pages.mount(Surface::Dock, id).is_none());
}
