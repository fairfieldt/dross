use oscar_desktop::{canvas::Canvas, protocol::*, server::Server};

fn click(s: &mut Server, x: i32, y: i32) {
    for down in [true, false] {
        s.input(Input::Pointer { x, y, down });
    }
}

#[test]
fn desktop_hit_targets_follow_names_and_leave_windows_and_mobile_alone() {
    let mut s = Server::new(640, 480).unwrap();
    let entries = "file\tnotes.txt\nfolder\tPhotos\nlink\tEditor.oscar-link\nfile\t../bad\n";
    s.set_desktop_files(entries);
    s.input(Input::Pointer {
        x: 20,
        y: 20,
        down: true,
    });
    assert_eq!(s.take_desktop_file(), None);
    s.input(Input::Pointer {
        x: 20,
        y: 100,
        down: false,
    });
    assert_eq!(s.take_desktop_file(), None, "dragging away cancels");
    click(&mut s, 20, 100);
    assert_eq!(s.take_desktop_file().as_deref(), Some("Photos"));
    click(&mut s, 20, 180);
    assert_eq!(s.take_desktop_file().as_deref(), Some("Editor.oscar-link"));
    click(&mut s, 20, 260);
    assert_eq!(s.take_desktop_file(), None);
    s.input(Input::Pointer {
        x: 20,
        y: 20,
        down: true,
    });
    s.set_desktop_files("file\treplaced.txt\n");
    s.input(Input::Pointer {
        x: 20,
        y: 20,
        down: false,
    });
    assert_eq!(s.take_desktop_file(), None, "list changed during press");
    s.request(
        7,
        Packet::new(
            1,
            0,
            Message::Create {
                width: 640,
                height: 480,
                title: "Cover".into(),
            },
        ),
    );
    click(&mut s, 50, 40);
    assert_eq!(s.take_desktop_file(), None, "covered icons are not hit");
    s.disconnect(7);
    click(&mut s, 20, 20);
    assert_eq!(s.take_desktop_file().as_deref(), Some("replaced.txt"));
    s.set_input_service(99, true);
    click(&mut s, 20, 20);
    assert_eq!(s.take_desktop_file(), None);
}

#[test]
fn full_desktop_offers_the_containing_folder_and_renders_incrementally() {
    let mut s = Server::new(640, 480).unwrap();
    let entries = (0..31)
        .map(|i| format!("file\tdocument-{i}\n"))
        .collect::<String>();
    s.set_desktop_files(&entries);
    click(&mut s, 550, 340);
    assert_eq!(s.take_desktop_file().as_deref(), Some(""));
    let mut expected = Canvas::new(640, 480).unwrap();
    s.paint_reference(&mut expected);
    assert_eq!(s.render().pixels(), expected.pixels());
}
