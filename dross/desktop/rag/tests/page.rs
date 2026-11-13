//! Which layout a size means, and the walk back through the pages of the small one
//! (1.13). Nothing is drawn here: a page is checked by what the stack says is showing.

use oscar_rag::window::page::{self, Page, Stack};

#[test]
fn a_small_size_is_the_small_layout_and_a_big_one_is_not() {
    // The phone, as the shell gives it: 360 wide, 732 with the keyboard down (1.13).
    assert!(page::compact(360, 732));
    // And with the keyboard up, which is 472 high. The same layout either way, because
    // the rule is one test and not a device name.
    assert!(page::compact(360, 472));
    // Landscape, which is the same layout and not a second one (1.13).
    assert!(page::compact(780, 312));
    // The window 1.3 draws, and anything above the line.
    assert!(!page::compact(960, 680));
    assert!(
        page::compact(639, 480),
        "under the width is enough on its own"
    );
    assert!(page::compact(640, 479), "and so is under the height");
    // Exactly on the line is the big layout: the numbers are the width and height a
    // small one is *under*.
    assert!(!page::compact(640, 480));
}

#[test]
fn the_pages_are_the_read_and_the_ones_that_open_over_them() {
    // The three the person walks through, and the two with a bar for the thumb (1.13).
    assert!(Page::Posts.reading());
    assert!(Page::Thread.reading());
    assert!(!Page::Reply.reading());
    assert!(!Page::Picture.reading());
    // Groups is where anyone starts, so it has nowhere to go back to (1.13).
    assert!(!Page::Groups.backed());
    for page in [Page::Posts, Page::Thread, Page::Reply, Page::Link] {
        assert!(page.backed(), "{page:?} has a Back");
    }
}

#[test]
fn opening_a_group_and_a_post_walks_down_the_pages() {
    let mut stack = Stack::new();
    assert_eq!(stack.top(), Page::Groups);
    // A single tap on a group is its posts (1.13).
    stack.show(Page::Posts);
    assert_eq!(stack.top(), Page::Posts);
    // And a single tap on a post is the thread.
    stack.show(Page::Thread);
    assert_eq!(stack.top(), Page::Thread);
    // Back comes off one page at a time, in the order 1.13 gives.
    assert_eq!(stack.back_to(), Some(Page::Posts));
    assert_eq!(stack.back_to(), Some(Page::Groups));
    // And it stops there: Groups is the bottom of the walk.
    assert_eq!(stack.back_to(), None);
    assert_eq!(stack.top(), Page::Groups);
    assert!(stack.at_bottom());
}

#[test]
fn going_to_a_group_from_a_thread_leaves_the_thread_behind() {
    let mut stack = Stack::new();
    stack.show(Page::Posts);
    stack.show(Page::Thread);
    // Choosing another group from the thread is going to that group's posts: the thread
    // is not behind it, because Back from a group's posts goes to the groups, not to a
    // thread that was left two pages ago (1.13).
    stack.show(Page::Posts);
    assert_eq!(stack.top(), Page::Posts);
    assert_eq!(stack.back_to(), Some(Page::Groups));
    // The same from a page that opened over another: the thread is still not stacked
    // under the new group.
    let mut stack = Stack::new();
    stack.show(Page::Posts);
    stack.show(Page::Thread);
    stack.show(Page::Reply);
    assert_eq!(stack.top(), Page::Reply);
    stack.show(Page::Posts);
    assert_eq!(stack.back_to(), Some(Page::Groups));
}

#[test]
fn a_page_that_opens_over_another_comes_back_to_it() {
    let mut stack = Stack::new();
    stack.show(Page::Posts);
    // Search, Go to Group, the Link dialog and the rest open over what is showing and
    // come back to it, which is what their Back is for (1.13).
    for over in [
        Page::Search,
        Page::GoTo,
        Page::Server,
        Page::Link,
        Page::Picture,
    ] {
        let mut stack = stack.clone();
        stack.show(over);
        assert_eq!(stack.top(), over);
        assert_eq!(stack.back_to(), Some(Page::Posts), "{over:?} goes back");
    }
    // An answer being written over a thread comes back to that thread (1.8).
    stack.show(Page::Thread);
    stack.show(Page::Reply);
    assert_eq!(stack.back_to(), Some(Page::Thread));
}

#[test]
fn a_page_comes_back_where_it_was_left() {
    let mut stack = Stack::new();
    // Nothing has been scrolled yet, which is the top.
    assert_eq!(stack.place(Page::Posts), 0);
    // Reading down a list, then down a thread.
    stack.show(Page::Posts);
    stack.leave(Page::Posts, 12);
    stack.show(Page::Thread);
    stack.leave(Page::Thread, 40);
    // Back to the list is where it was, and on to the thread again is where that was
    // left, not the top (1.13).
    stack.back_to();
    assert_eq!(stack.place(Page::Posts), 12);
    stack.show(Page::Thread);
    assert_eq!(stack.place(Page::Thread), 40);
    // A different page keeps its own place, and a page never shown starts at the top.
    stack.leave(Page::Thread, 7);
    assert_eq!(stack.place(Page::Posts), 12);
    assert_eq!(stack.place(Page::Reply), 0);
}
