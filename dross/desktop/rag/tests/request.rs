//! Every endpoint 2.2 lists, asked the way it says, and nothing sent at all when a
//! name wouldn't survive the asking.

use oscar_rag::request::{
    self, CommentSort, Method, Request, SearchSort, Sort, Submit, Top, UserSort, Vote,
};

/// The path of a request that should be askable.
fn path(request: &Request) -> String {
    request
        .exchange()
        .unwrap_or_else(|| panic!("{request:?} should be askable"))
        .path
}

/// The whole exchange, as a string, for the bodies.
fn sent(request: &Request) -> String {
    let exchange = request
        .exchange()
        .unwrap_or_else(|| panic!("{request:?} should be askable"));
    match exchange.body {
        Some(body) => format!(
            "{} {} {}\n{}",
            method(exchange.method),
            exchange.path,
            exchange.accept,
            body
        ),
        None => format!(
            "{} {} {}",
            method(exchange.method),
            exchange.path,
            exchange.accept
        ),
    }
}

fn method(method: Method) -> &'static str {
    match method {
        Method::Get => "GET",
        Method::Post => "POST",
    }
}

/// A listing, with everything optional left out.
fn listing(group: &str) -> Request {
    Request::Listing {
        group: group.into(),
        sort: Sort::Hot,
        t: Top::Week,
        after: None,
    }
}

fn thread(group: &str, link: &str) -> Request {
    Request::Comments {
        group: group.into(),
        link: link.into(),
        sort: CommentSort::Best,
    }
}

#[test]
fn the_small_reads_are_plain_gets() {
    assert_eq!(sent(&Request::Health), "GET /api/health application/json");
    assert_eq!(sent(&Request::Me), "GET /api/me application/json");
    assert_eq!(
        sent(&Request::Accounts),
        "GET /api/accounts application/json"
    );
    assert_eq!(sent(&Request::Subs), "GET /api/subs application/json");
    assert_eq!(
        sent(&Request::About {
            group: "rust".into()
        }),
        "GET /api/r/rust/about application/json"
    );
}

#[test]
fn a_group_is_asked_by_name_with_its_sort_and_a_page_size() {
    assert_eq!(path(&listing("rust")), "/api/r/rust?sort=hot&limit=25");
    // `t` belongs to `top` and to nothing else (2.2).
    assert_eq!(
        path(&Request::Listing {
            group: "rust".into(),
            sort: Sort::Top,
            t: Top::Year,
            after: None
        }),
        "/api/r/rust?sort=top&t=year&limit=25"
    );
    assert_eq!(
        path(&Request::Listing {
            group: "rust".into(),
            sort: Sort::New,
            t: Top::Year,
            after: None
        }),
        "/api/r/rust?sort=new&limit=25"
    );
    // The next page is asked for by the cursor the last one gave.
    assert_eq!(
        path(&Request::Listing {
            group: "rust".into(),
            sort: Sort::Hot,
            t: Top::Week,
            after: Some("t3_z9".into())
        }),
        "/api/r/rust?sort=hot&after=t3_z9&limit=25"
    );
}

#[test]
fn every_sort_a_group_offers_is_asked_by_its_own_name() {
    // 1.5: Hot New Top Rising, and Best on the front page only.
    for (sort, name) in [
        (Sort::Hot, "hot"),
        (Sort::New, "new"),
        (Sort::Top, "top"),
        (Sort::Rising, "rising"),
        (Sort::Best, "best"),
    ] {
        assert!(
            path(&Request::Listing {
                group: "front".into(),
                sort,
                t: Top::Day,
                after: None
            })
            .contains(&format!("sort={name}"))
        );
    }
    for (t, name) in [
        (Top::Hour, "hour"),
        (Top::Day, "day"),
        (Top::Week, "week"),
        (Top::Month, "month"),
        (Top::Year, "year"),
        (Top::All, "all"),
    ] {
        assert!(
            path(&Request::Listing {
                group: "rust".into(),
                sort: Sort::Top,
                t,
                after: None
            })
            .contains(&format!("t={name}"))
        );
    }
}

#[test]
fn a_group_of_them_is_asked_as_one_name() {
    // 2.2: a+b+c is one name to qoi, `+` and all.
    assert_eq!(
        path(&listing("games+boards")),
        "/api/r/games+boards?sort=hot&limit=25"
    );
    assert_eq!(path(&listing("all")), "/api/r/all?sort=hot&limit=25");
    assert_eq!(path(&listing("front")), "/api/r/front?sort=hot&limit=25");
}

#[test]
fn a_user_is_asked_by_name() {
    assert_eq!(
        path(&Request::User {
            name: "seaofbroccoli".into(),
            sort: UserSort::New,
            after: None
        }),
        "/api/user/seaofbroccoli?sort=new&limit=25"
    );
    for (sort, name) in [
        (UserSort::Hot, "hot"),
        (UserSort::New, "new"),
        (UserSort::Top, "top"),
        (UserSort::Controversial, "controversial"),
    ] {
        assert!(
            path(&Request::User {
                name: "a-b_1".into(),
                sort,
                after: None
            })
            .contains(&format!("sort={name}"))
        );
    }
}

#[test]
fn a_search_is_asked_with_its_words_and_scope() {
    let all = Request::Search {
        query: "rust borrow".into(),
        group: None,
        sort: SearchSort::Relevance,
        t: Top::All,
        after: None,
    };
    // No `sub` at all is qoi's "all" (2.2).
    assert_eq!(
        path(&all),
        "/api/search?q=rust%20borrow&sort=relevance&limit=25"
    );

    let scoped = Request::Search {
        query: "d700".into(),
        group: Some("hardware".into()),
        sort: SearchSort::Top,
        t: Top::Month,
        after: Some("t3_z9".into()),
    };
    assert_eq!(
        path(&scoped),
        "/api/search?q=d700&sub=hardware&sort=top&t=month&after=t3_z9&limit=25"
    );
    for (sort, name) in [
        (SearchSort::Relevance, "relevance"),
        (SearchSort::Hot, "hot"),
        (SearchSort::New, "new"),
        (SearchSort::Top, "top"),
        (SearchSort::Comments, "comments"),
    ] {
        let request = Request::Search {
            query: "x".into(),
            group: None,
            sort,
            t: Top::All,
            after: None,
        };
        assert!(path(&request).contains(&format!("sort={name}")));
    }
}

#[test]
fn a_thread_is_asked_by_group_and_link() {
    assert_eq!(
        sent(&thread("rust", "z1")),
        "GET /api/r/rust/comments/z1?sort=best application/json"
    );
    // A compound group is one name here too (2.2).
    assert!(path(&thread("games+boards", "z1")).starts_with("/api/r/games+boards/comments/z1"));
    for (sort, name) in [
        (CommentSort::Best, "best"),
        (CommentSort::Top, "top"),
        (CommentSort::New, "new"),
        (CommentSort::Old, "old"),
        (CommentSort::Controversial, "controversial"),
        (CommentSort::QandA, "qa"),
    ] {
        let request = Request::Comments {
            group: "rust".into(),
            link: "z1".into(),
            sort,
        };
        assert!(path(&request).ends_with(&format!("?sort={name}")));
    }
}

#[test]
fn what_is_held_back_is_asked_two_ways() {
    // A branch under a comment: by its parent.
    assert_eq!(
        path(&Request::More {
            link: "z1".into(),
            parent: Some("t1_c1".into()),
            ids: vec!["c9".into()],
            sort: CommentSort::Best,
        }),
        // Both, as Webb asks: the parent is what qoi reads at, the ids are what it keeps.
        "/api/more?link=z1&parent=t1_c1&ids=c9&sort=best"
    );
    // A top-level marker: by its ids.
    assert_eq!(
        path(&Request::More {
            link: "z1".into(),
            parent: None,
            ids: vec!["c3".into(), "c4".into()],
            sort: CommentSort::Top,
        }),
        "/api/more?link=z1&ids=c3,c4&sort=top"
    );
    // Neither is nothing to ask.
    assert_eq!(
        Request::More {
            link: "z1".into(),
            parent: None,
            ids: vec![],
            sort: CommentSort::Best
        }
        .exchange(),
        None
    );
}

#[test]
fn a_vote_carries_the_direction_as_a_number() {
    for (dir, number) in [(Vote::Up, "1"), (Vote::Down, "-1"), (Vote::None, "0")] {
        assert_eq!(
            sent(&Request::Vote {
                id: "t3_z1".into(),
                dir
            }),
            format!("POST /api/vote application/json\n{{\"id\":\"t3_z1\",\"dir\":\"{number}\"}}")
        );
    }
}

#[test]
fn a_reply_is_sent_as_json_that_says_what_it_is() {
    assert_eq!(
        sent(&Request::Comment {
            parent: "t1_c1".into(),
            text: "Thanks.\"\\ done".into()
        }),
        "POST /api/comment application/json\n{\"parent\":\"t1_c1\",\"text\":\"Thanks.\\\"\\\\ done\"}"
    );
}

#[test]
fn a_body_escapes_what_would_break_it() {
    // Quotes, backslashes, and the control characters, as `\uXXXX`, so the body is
    // always something the server can read whatever it thinks the encoding is.
    let body = Request::Comment {
        parent: "t3_z1".into(),
        text: "a\"b\\c\nd\te\u{1}é".into(),
    }
    .exchange();
    let body = body.unwrap().body.unwrap();
    assert_eq!(
        body,
        "{\"parent\":\"t3_z1\",\"text\":\"a\\\"b\\\\c\\nd\\te\\u0001é\"}"
    );
}

#[test]
fn a_new_post_is_sent_as_text_or_as_a_link() {
    assert_eq!(
        sent(&Request::Submit {
            group: "rust".into(),
            title: "A note".into(),
            kind: Submit::Text {
                text: "The body".into(),
                nsfw: false
            },
        }),
        "POST /api/submit application/json\n{\"sr\":\"rust\",\"title\":\"A note\",\"kind\":\"self\",\"text\":\"The body\"}"
    );
    assert_eq!(
        sent(&Request::Submit {
            group: "rust".into(),
            title: "A note".into(),
            kind: Submit::Link {
                url: "https://example.com/a".into(),
                nsfw: true
            },
        }),
        "POST /api/submit application/json\n{\"sr\":\"rust\",\"title\":\"A note\",\"kind\":\"link\",\"url\":\"https://example.com/a\",\"nsfw\":\"true\"}"
    );
    // qoi takes `url` or `text`, never both: the one that isn't meant isn't sent at all.
    let text = Request::Submit {
        group: "rust".into(),
        title: "t".into(),
        kind: Submit::Text {
            text: "x".into(),
            nsfw: false,
        },
    }
    .exchange()
    .unwrap()
    .body
    .unwrap();
    assert!(!text.contains("url"), "{text}");
    let link = Request::Submit {
        group: "rust".into(),
        title: "t".into(),
        kind: Submit::Link {
            url: "https://e.com".into(),
            nsfw: false,
        },
    }
    .exchange()
    .unwrap()
    .body
    .unwrap();
    assert!(!link.contains("text"), "{link}");
    assert!(!link.contains("nsfw"), "{link}");
}

#[test]
fn joining_or_leaving_a_group_is_sent_by_name() {
    assert_eq!(
        sent(&Request::Subscribe {
            group: "rust".into(),
            subscribe: true
        }),
        "POST /api/subscribe application/json\n{\"sub\":\"rust\",\"subscribe\":true}"
    );
    assert_eq!(
        sent(&Request::Subscribe {
            group: "rust".into(),
            subscribe: false
        }),
        // A real false. qoi checks that this is one and answers 400 to a string.
        "POST /api/subscribe application/json\n{\"sub\":\"rust\",\"subscribe\":false}"
    );
    // qoi refuses a compound here, so one is never asked for (2.2).
    assert_eq!(
        Request::Subscribe {
            group: "games+boards".into(),
            subscribe: true
        }
        .exchange(),
        None
    );
}

#[test]
fn an_account_is_chosen_by_name() {
    assert_eq!(
        sent(&Request::SelectAccount { name: "alt".into() }),
        "POST /api/account application/json\n{\"name\":\"alt\"}"
    );
}

#[test]
fn a_picture_is_asked_through_the_server() {
    // 2.2: the address is one query value of its own, and the accept line is the
    // picture's, not the JSON one.
    assert_eq!(
        sent(&Request::Picture {
            url: "https://i.redd.it/z2.jpg".into()
        }),
        "GET /media?u=https%3A%2F%2Fi.redd.it%2Fz2.jpg image/jpeg, image/png"
    );
    // A character that would end the value is encoded, so one address stays one address.
    assert!(
        path(&Request::Picture {
            url: "https://x/a?b=1&c=2".into()
        })
        .ends_with("u=https%3A%2F%2Fx%2Fa%3Fb%3D1%26c%3D2")
    );
}

#[test]
fn a_name_that_isn_t_one_is_never_sent() {
    // Every one of these would come back as qoi's own 400, in words nobody wrote (1.11).
    let nothing = [
        Request::Listing {
            group: "".into(),
            sort: Sort::Hot,
            t: Top::Week,
            after: None,
        },
        Request::Listing {
            group: "no such group".into(),
            sort: Sort::Hot,
            t: Top::Week,
            after: None,
        },
        Request::Listing {
            group: "rust+".into(),
            sort: Sort::Hot,
            t: Top::Week,
            after: None,
        },
        Request::Listing {
            group: "a.b".into(),
            sort: Sort::Hot,
            t: Top::Week,
            after: None,
        },
        Request::Listing {
            group: "r".repeat(65),
            sort: Sort::Hot,
            t: Top::Week,
            after: None,
        },
        Request::About {
            group: "../..".into(),
        },
        Request::User {
            name: "".into(),
            sort: UserSort::Hot,
            after: None,
        },
        Request::User {
            name: "a b".into(),
            sort: UserSort::Hot,
            after: None,
        },
        Request::User {
            name: "a".repeat(33),
            sort: UserSort::Hot,
            after: None,
        },
        Request::Search {
            query: "".into(),
            group: None,
            sort: SearchSort::Relevance,
            t: Top::All,
            after: None,
        },
        Request::Search {
            query: "x".into(),
            group: Some("n o".into()),
            sort: SearchSort::Relevance,
            t: Top::All,
            after: None,
        },
        thread("", "z1"),
        thread("rust", ""),
        thread("rust", "z1!"),
        thread("rust", &"z".repeat(33)),
        Request::More {
            link: "z1!".into(),
            parent: None,
            ids: vec!["c3".into()],
            sort: CommentSort::Best,
        },
        Request::More {
            link: "z1".into(),
            parent: Some("t2_c1".into()),
            ids: vec![],
            sort: CommentSort::Best,
        },
        Request::More {
            link: "z1".into(),
            parent: None,
            ids: core::iter::repeat_n("c3".to_string(), 101).collect(),
            sort: CommentSort::Best,
        },
        Request::Vote {
            id: "t3_z1!".into(),
            dir: Vote::Up,
        },
        Request::Vote {
            id: "z1".into(),
            dir: Vote::Up,
        },
        Request::Comment {
            parent: "t3_z1".into(),
            text: "".into(),
        },
        Request::Comment {
            parent: "t3_z1".into(),
            text: "x".repeat(40_001),
        },
        Request::Comment {
            parent: "nope".into(),
            text: "x".into(),
        },
        Request::Submit {
            group: "rust".into(),
            title: "".into(),
            kind: Submit::Text {
                text: "x".into(),
                nsfw: false,
            },
        },
        Request::Submit {
            group: "rust".into(),
            title: "t".repeat(301),
            kind: Submit::Text {
                text: "x".into(),
                nsfw: false,
            },
        },
        Request::Submit {
            group: "rust".into(),
            title: "t".into(),
            kind: Submit::Link {
                url: "h".repeat(4097),
                nsfw: false,
            },
        },
        Request::SelectAccount { name: "".into() },
        Request::Subscribe {
            group: "n o".into(),
            subscribe: true,
        },
        Request::Picture { url: "".into() },
        Request::Picture {
            url: "h".repeat(4097),
        },
    ];
    for request in &nothing {
        assert_eq!(
            request.exchange(),
            None,
            "{} should not be sent",
            asked(request)
        );
    }
}

#[test]
fn names_that_are_names_are_sent() {
    // The other side of the same rule: nothing is refused that qoi would answer.
    let something = [
        listing("games_2"),
        listing("a+b+c+d"),
        listing("all"),
        Request::User {
            name: "a-b_1".into(),
            sort: UserSort::Hot,
            after: None,
        },
        thread("r_rust", "Z1abc"),
        Request::Vote {
            id: "t1_c1".into(),
            dir: Vote::Down,
        },
        Request::Vote {
            id: "t3_1abcdef".into(),
            dir: Vote::None,
        },
        Request::Comment {
            parent: "t3_1abcdef".into(),
            text: "x".into(),
        },
        Request::Picture {
            url: "https://i.redd.it/a-b_c~d.jpg".into(),
        },
    ];
    for request in &something {
        assert!(
            request.exchange().is_some(),
            "{} should be sent",
            asked(request)
        );
    }
}

/// A request shown as what it asks for, so a failing test says which one it is.
fn asked(request: &Request) -> String {
    format!("{request:?}")
}

/// The names 2.2 gives are the only ones that reach a path.
#[test]
fn no_path_is_built_from_an_unchecked_name() {
    // A `..` is what turns a path into somewhere else; it is never a group.
    assert_eq!(Request::About { group: "..".into() }.exchange(), None);
    assert_eq!(thread("..", "z1").exchange(), None);
    assert_eq!(
        Request::User {
            name: "..".into(),
            sort: UserSort::Hot,
            after: None
        }
        .exchange(),
        None
    );
    // A name that would start a second parameter, or say where one ends, is one too.
    assert_eq!(path(&listing("rust")).matches('&').count(), 1);
    assert_eq!(
        path(&Request::Search {
            query: "a&b=c".into(),
            group: None,
            sort: SearchSort::Relevance,
            t: Top::All,
            after: None
        }),
        "/api/search?q=a%26b%3Dc&sort=relevance&limit=25"
    );
    // The words are one value however they are written.
    assert_eq!(
        path(&Request::Search {
            query: "a?b#c/d%e".into(),
            group: None,
            sort: SearchSort::Relevance,
            t: Top::All,
            after: None
        }),
        "/api/search?q=a%3Fb%23c%2Fd%25e&sort=relevance&limit=25"
    );
}

/// The page size is the one 2.2 names, wherever a page is asked for.
#[test]
fn every_page_asks_for_the_same_size() {
    let pages = [
        path(&listing("rust")),
        path(&Request::User {
            name: "a".into(),
            sort: UserSort::Hot,
            after: None,
        }),
        path(&Request::Search {
            query: "q".into(),
            group: None,
            sort: SearchSort::Relevance,
            t: Top::All,
            after: None,
        }),
    ];
    for page in &pages {
        assert!(page.contains(&format!("limit={}", request::PAGE)), "{page}");
    }
}

// --- what a vote means when the thing already says it (1.8) ---

#[test]
fn the_same_vote_again_is_no_vote_at_all() {
    // Up on what's upvoted is the vote taken back; anything else is the vote asked for.
    assert_eq!(Vote::Up.aimed(Some(true)), Vote::None);
    assert_eq!(Vote::Down.aimed(Some(false)), Vote::None);
    assert_eq!(Vote::Up.aimed(Some(false)), Vote::Up);
    assert_eq!(Vote::Down.aimed(Some(true)), Vote::Down);
    assert_eq!(Vote::Up.aimed(None), Vote::Up);
    assert_eq!(Vote::Down.aimed(None), Vote::Down);
    // Taking a vote back is always asked for as no vote, whatever it was.
    assert_eq!(Vote::None.aimed(Some(true)), Vote::None);
}
