//! Which shared call serves each i386 system call, and how its arguments become the shared handler's. Numbers:
//! Linux's arch/x86/entry/syscalls/syscall_32.tbl, as zig's musl ships it (asm/unistd_32.h); `i386-layout.c` states
//! each against the headers and the tests here hold the table to it.
use super::layout::{self, Layout};
use super::super::Errno;
use alloc::vec::Vec;

/// Where one of the shared handler's arguments comes from.
#[derive(Clone, Copy)]
pub enum Arg {
    /// The register as it is: a pointer, an unsigned value, or an `int` the handler reads as 32 bits.
    Word(usize),
    /// The register sign-extended: an `int` or `long` the handler reads as 64 bits.
    Signed(usize),
    /// A 64-bit value in this register and the next, low half first.
    Pair(usize),
    /// A 16-bit user or group ID; all ones (none) stays all ones as 32 bits.
    Id16(usize),
    /// A file offset in 4096-byte pages.
    Pages(usize),
    /// A structure the call reads.
    In(usize, &'static Layout),
    /// A structure the call fills in.
    Out(usize, &'static Layout),
    /// A structure the call fills in, with its own conversion to the program's form.
    OutWith(usize, &'static Layout, fn(&[u8]) -> Result<Vec<u8>, Errno>),
    /// A structure the call reads and fills in.
    InOut(usize, &'static Layout),
    /// An array of structures the call reads, as many as the second register says.
    Array(usize, usize, &'static Layout),
    /// A value of its own.
    Value(u64),
}

/// How an i386 call is served.
#[derive(Clone, Copy)]
pub enum Route {
    /// By the shared call of this number, with the registers as they are.
    Direct(u64),
    /// By the shared call of this number, with arguments made from the program's.
    Shared(u64, [Arg; 6]),
    /// By a conversion of its own (`calls` and `socket`), which serves this shared call.
    Own(u64),
}

/// These arguments, and zeroes after them.
pub const fn args<const N: usize>(arguments: [Arg; N]) -> [Arg; 6] {
    let mut all = [Arg::Value(0); 6];
    let mut index = 0;
    while index < N {
        all[index] = arguments[index];
        index += 1;
    }
    all
}
/// The shared call `number`, with these arguments.
const fn shared<const N: usize>(number: u64, arguments: [Arg; N]) -> Route {
    Route::Shared(number, args(arguments))
}

/// How call `number` is served; `None` for those this doesn't serve (ENOSYS).
pub fn route(number: u64) -> Option<Route> {
    use Arg::*;
    use Route::{Direct, Own};
    use layout::*;
    Some(match number {
        1 => Direct(60),
        2 => Direct(57),
        3 => Direct(0),
        4 => Direct(1),
        5 => Direct(2),
        6 => Direct(3),
        7 => shared(61, [Word(0), Word(1), Word(2), Value(0)]),
        8 => Direct(85),
        9 => Direct(86),
        10 => Direct(87),
        11 => Own(59),
        12 => Direct(80),
        13 => shared(201, [Out(0, &LONG)]),
        14 => Direct(133),
        15 => Direct(90),
        16 => shared(94, [Word(0), Id16(1), Id16(2)]),
        19 => Own(8),
        20 => Direct(39),
        21 => Direct(165),
        22 => shared(166, [Word(0), Value(0)]),
        23 => shared(105, [Id16(0)]),
        24 => Own(102),
        27 => Direct(37),
        29 => Direct(34),
        30 => shared(235, [Word(0), In(1, &UTIMBUF)]),
        33 => Direct(21),
        36 => Direct(162),
        37 => Direct(62),
        38 => Direct(82),
        39 => Direct(83),
        40 => Direct(84),
        41 => Direct(32),
        42 => Direct(22),
        43 => shared(100, [Out(0, &TMS)]),
        45 => Direct(12),
        46 => shared(106, [Id16(0)]),
        47 => Own(104),
        49 => Own(107),
        50 => Own(108),
        51 => Direct(163),
        52 => Direct(166),
        54 => Own(16),
        55 => Own(72),
        57 => Direct(109),
        60 => Direct(95),
        61 => Direct(161),
        63 => Direct(33),
        64 => Direct(110),
        65 => Direct(111),
        66 => Direct(112),
        67 => shared(13, [Word(0), In(1, &OLD_SIGACTION), Out(2, &OLD_SIGACTION), Value(8)]),
        70 => shared(113, [Id16(0), Id16(1)]),
        71 => shared(114, [Id16(0), Id16(1)]),
        72 => Own(130),
        73 => shared(127, [Out(0, &SIGSET32)]),
        74 => Direct(170),
        75 => shared(160, [Word(0), In(1, &RLIMIT)]),
        76 => Own(97),
        77 => shared(98, [Word(0), Out(1, &RUSAGE)]),
        78 => shared(96, [Out(0, &OLD_TIME), Word(1)]),
        80 => Own(115),
        81 => Own(116),
        82 => Own(23),
        83 => Direct(88),
        85 => Direct(89),
        87 => Direct(167),
        88 => Direct(169),
        90 => Own(9),
        91 => Direct(11),
        92 => shared(76, [Word(0), Signed(1)]),
        93 => shared(77, [Word(0), Signed(1)]),
        94 => Direct(91),
        95 => shared(93, [Word(0), Id16(1), Id16(2)]),
        96 => Direct(140),
        97 => Direct(141),
        99 => shared(137, [Word(0), Out(1, &OLD_STATFS)]),
        100 => shared(138, [Word(0), Out(1, &OLD_STATFS)]),
        102 => Own(41),
        103 => Direct(103),
        104 => shared(38, [Word(0), In(1, &OLD_TIMES), Out(2, &OLD_TIMES)]),
        105 => shared(36, [Word(0), Out(1, &OLD_TIMES)]),
        106 => shared(4, [Word(0), OutWith(1, &OLD_STAT, old_stat)]),
        107 => shared(6, [Word(0), OutWith(1, &OLD_STAT, old_stat)]),
        108 => shared(5, [Word(0), OutWith(1, &OLD_STAT, old_stat)]),
        111 => Direct(153),
        114 => shared(61, [Word(0), Word(1), Word(2), Out(3, &RUSAGE)]),
        115 => Direct(168),
        116 => shared(99, [OutWith(0, &SYSINFO, sysinfo)]),
        118 => Direct(74),
        // sigreturn and rt_sigreturn: the frame a handler returns from is the supervisor's, whichever the program
        // made it with.
        119 | 173 => Direct(15),
        120 => Own(56),
        121 => Direct(171),
        122 => Direct(63),
        125 => Direct(10),
        126 => Own(14),
        132 => Direct(121),
        133 => Direct(81),
        136 => Direct(135),
        138 => shared(122, [Id16(0)]),
        139 => shared(123, [Id16(0)]),
        140 => Own(8),
        142 => Own(23),
        143 => Direct(73),
        144 => Direct(26),
        145 => shared(19, [Word(0), Array(1, 2, &IOVEC), Word(2)]),
        146 => shared(20, [Word(0), Array(1, 2, &IOVEC), Word(2)]),
        147 => Direct(124),
        148 => Direct(75),
        150 => Direct(149),
        151 => Direct(150),
        152 => Direct(151),
        153 => Direct(152),
        154 => Direct(142),
        155 => Direct(143),
        156 => Direct(144),
        157 => Direct(145),
        158 => Direct(24),
        159 => Direct(146),
        160 => Direct(147),
        161 => shared(148, [Word(0), Out(1, &OLD_TIME)]),
        162 => shared(35, [In(0, &OLD_TIME), Out(1, &OLD_TIME)]),
        163 => Direct(25),
        164 => shared(117, [Id16(0), Id16(1), Id16(2)]),
        165 => Own(118),
        // poll: a negative timeout waits for ever.
        168 => shared(7, [Word(0), Word(1), Signed(2)]),
        170 => shared(119, [Id16(0), Id16(1), Id16(2)]),
        171 => Own(120),
        172 => Direct(157),
        174 => shared(13, [Word(0), In(1, &SIGACTION), Out(2, &SIGACTION), Word(3)]),
        175 => Direct(14),
        176 => Direct(127),
        177 => shared(128, [Word(0), Out(1, &SIGINFO), In(2, &OLD_TIME), Word(3)]),
        179 => Direct(130),
        180 => shared(17, [Word(0), Word(1), Word(2), Pair(3)]),
        181 => shared(18, [Word(0), Word(1), Word(2), Pair(3)]),
        182 => shared(92, [Word(0), Id16(1), Id16(2)]),
        183 => Direct(79),
        184 => Direct(125),
        185 => Direct(126),
        186 => shared(131, [In(0, &STACK), Out(1, &STACK)]),
        187 => shared(40, [Word(0), Word(1), InOut(2, &LONG), Word(3)]),
        190 => Direct(58),
        191 => shared(97, [Word(0), Out(1, &RLIMIT)]),
        192 => shared(9, [Word(0), Word(1), Word(2), Word(3), Word(4), Pages(5)]),
        193 => shared(76, [Word(0), Pair(1)]),
        194 => shared(77, [Word(0), Pair(1)]),
        195 => shared(4, [Word(0), Out(1, &STAT64)]),
        196 => shared(6, [Word(0), Out(1, &STAT64)]),
        197 => shared(5, [Word(0), Out(1, &STAT64)]),
        198 => Direct(94),
        199 => Direct(102),
        200 => Direct(104),
        201 => Direct(107),
        202 => Direct(108),
        203 => Direct(113),
        204 => Direct(114),
        205 => Direct(115),
        206 => Direct(116),
        207 => Direct(93),
        208 => Direct(117),
        209 => Direct(118),
        210 => Direct(119),
        211 => Direct(120),
        212 => Direct(92),
        213 => Direct(105),
        214 => Direct(106),
        215 => Direct(122),
        216 => Direct(123),
        217 => Direct(155),
        218 => Direct(27),
        219 => Direct(28),
        220 => Direct(217),
        221 => Own(72),
        224 => Direct(186),
        225 => shared(187, [Word(0), Pair(1), Word(3)]),
        226 => Direct(188),
        227 => Direct(189),
        228 => Direct(190),
        229 => Direct(191),
        230 => Direct(192),
        231 => Direct(193),
        232 => Direct(194),
        233 => Direct(195),
        234 => Direct(196),
        235 => Direct(197),
        236 => Direct(198),
        237 => Direct(199),
        238 => Direct(200),
        239 => Direct(40),
        240 | 422 => Own(202),
        241 => Direct(203),
        242 => Direct(204),
        243 | 244 => Own(158),
        250 => shared(221, [Word(0), Pair(1), Word(3), Word(4)]),
        252 => Direct(231),
        254 => Direct(213),
        255 => Direct(233),
        256 => Direct(232),
        257 => Direct(216),
        258 => Direct(218),
        264 => shared(227, [Word(0), In(1, &OLD_TIME)]),
        265 => shared(228, [Word(0), Out(1, &OLD_TIME)]),
        266 => shared(229, [Word(0), Out(1, &OLD_TIME)]),
        267 => shared(230, [Word(0), Word(1), In(2, &OLD_TIME), Out(3, &OLD_TIME)]),
        268 => Own(137),
        269 => Own(138),
        270 => Direct(234),
        271 => shared(235, [Word(0), In(1, &OLD_TIMES)]),
        272 => shared(221, [Word(0), Pair(1), Pair(3), Word(5)]),
        284 => shared(247, [Word(0), Word(1), Out(2, &SIGINFO), Word(3), Out(4, &RUSAGE)]),
        289 => Direct(251),
        290 => Direct(252),
        291 => Direct(253),
        292 => Direct(254),
        293 => Direct(255),
        295 => Direct(257),
        296 => Direct(258),
        297 => Direct(259),
        298 => Direct(260),
        299 => shared(261, [Word(0), Word(1), In(2, &OLD_TIMES)]),
        300 => shared(262, [Word(0), Word(1), Out(2, &STAT64), Word(3)]),
        301 => Direct(263),
        302 => Direct(264),
        303 => Direct(265),
        304 => Direct(266),
        305 => Direct(267),
        306 => Direct(268),
        307 => Direct(269),
        308 | 413 => Own(270),
        309 => shared(271, [Word(0), Word(1), In(2, &OLD_TIME), Word(3), Word(4)]),
        310 => Direct(272),
        311 => Direct(273),
        313 => Direct(275),
        314 => shared(277, [Word(0), Pair(1), Pair(3), Word(5)]),
        315 => Direct(276),
        318 => Direct(309),
        319 => Direct(281),
        320 => shared(280, [Word(0), Word(1), In(2, &OLD_TIMES), Word(3)]),
        321 => Direct(282),
        322 => Direct(283),
        323 => Direct(284),
        324 => shared(285, [Word(0), Word(1), Pair(2), Pair(4)]),
        325 => shared(286, [Word(0), Word(1), In(2, &OLD_TIMES), Out(3, &OLD_TIMES)]),
        326 => shared(287, [Word(0), Out(1, &OLD_TIMES)]),
        327 => Direct(289),
        328 => Direct(290),
        329 => Direct(291),
        330 => Direct(292),
        331 => Direct(293),
        332 => Direct(294),
        333 => shared(295, [Word(0), Array(1, 2, &IOVEC), Word(2), Pair(3)]),
        334 => shared(296, [Word(0), Array(1, 2, &IOVEC), Word(2), Pair(3)]),
        336 => Direct(298),
        337 | 417 => Own(299),
        340 => Direct(302),
        344 => Direct(306),
        345 => Own(307),
        346 => Direct(308),
        353 => Direct(316),
        355 => Direct(318),
        356 => Direct(319),
        359 => Direct(41),
        360 => Direct(53),
        361 => Direct(49),
        362 => Direct(42),
        363 => Direct(50),
        364 => Direct(288),
        365 => Own(55),
        366 => Own(54),
        367 => Direct(51),
        368 => Direct(52),
        369 => Direct(44),
        370 => Own(46),
        371 => Direct(45),
        372 => Own(47),
        373 => Direct(48),
        374 => Direct(323),
        375 => Direct(324),
        376 => Direct(325),
        377 => Direct(326),
        378 => shared(327, [Word(0), Array(1, 2, &IOVEC), Word(2), Pair(3), Word(5)]),
        379 => shared(328, [Word(0), Array(1, 2, &IOVEC), Word(2), Pair(3), Word(5)]),
        380 => Direct(329),
        381 => Direct(330),
        382 => Direct(331),
        383 => Direct(332),
        386 => Direct(334),
        403 => Direct(228),
        404 => shared(227, [Word(0), In(1, &TIME64)]),
        406 => Direct(229),
        407 => shared(230, [Word(0), Word(1), In(2, &TIME64), Out(3, &TIME64)]),
        410 => Direct(287),
        411 => shared(286, [Word(0), Word(1), In(2, &TIMES64), Word(3)]),
        412 => shared(280, [Word(0), Word(1), In(2, &TIMES64), Word(3)]),
        414 => shared(271, [Word(0), Word(1), In(2, &TIME64), Word(3), Word(4)]),
        421 => shared(128, [Word(0), Out(1, &SIGINFO), In(2, &TIME64), Word(3)]),
        423 => Direct(148),
        // From here the numbers are the same on every architecture. pidfd_send_signal's siginfo and process_madvise's
        // vector differ, as do the arguments of the calls left out.
        425..=434 | 436..=439 | 442 | 444..=446 | 448 | 450..=452 => Direct(number),
        441 => shared(441, [Word(0), Word(1), Word(2), In(3, &TIME64), Word(4), Word(5)]),
        _ => return None,
    })
}

impl Route {
    /// The shared call that serves it.
    pub fn operation(self) -> u64 {
        match self {
            Route::Direct(number) | Route::Shared(number, _) | Route::Own(number) => number,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::layout::tests::Header;
    use super::*;

    #[test]
    fn calls_passed_on_as_they_are_match_the_headers() {
        let header = Header::read();
        for &(guest, shared) in &header.direct {
            match route(guest) {
                Some(Route::Direct(number)) => assert_eq!(number, shared, "{guest}"),
                _ => panic!("{guest} is not passed on as it is"),
            }
        }
        for number in 0..512 {
            if let Some(Route::Direct(_)) = route(number) {
                assert!(header.direct.iter().any(|&(guest, _)| guest == number), "{number} is not stated");
            }
        }
    }

    #[test]
    fn every_converted_call_is_stated() {
        let header = Header::read();
        let stated: Vec<u64> = header.guest.numbers.values().copied().collect();
        for number in 0..512 {
            if let Some(Route::Shared(..) | Route::Own(_)) = route(number) {
                assert!(stated.contains(&number), "{number} is not stated");
            }
        }
        // Each stated call has a route, and the shared numbers it is served by are x86-64's.
        for (name, &number) in &header.guest.numbers {
            assert!(route(number).is_some(), "{name} ({number}) has no route");
        }
        for (name, number) in [("rt_sigaction", 13), ("stat", 4), ("wait4", 61), ("futex", 202), ("newfstatat", 262)] {
            assert_eq!(header.shared.numbers.get(name), Some(&number), "{name}");
        }
    }

    #[test]
    fn arguments_take_the_registers_they_say() {
        // pread64(fd, buf, count, offset low, offset high).
        use Arg::{Pair, Value, Word};
        assert!(matches!(route(180), Some(Route::Shared(17, [Word(0), Word(1), Word(2), Pair(3), Value(0), Value(0)]))));
        // mmap2's offset is in pages.
        assert!(matches!(route(192), Some(Route::Shared(9, [.., Arg::Pages(5)]))));
        assert!(route(17).is_none() && route(453).is_none() && route(u64::MAX).is_none());
        for number in 0..512 {
            let Some(Route::Shared(_, arguments)) = route(number) else { continue };
            for argument in arguments {
                let last = match argument {
                    Arg::Pair(at) => at + 1,
                    Arg::Array(at, count, _) => at.max(count),
                    Arg::Word(at) | Arg::Signed(at) | Arg::Id16(at) | Arg::Pages(at) => at,
                    Arg::In(at, _) | Arg::Out(at, _) | Arg::OutWith(at, ..) | Arg::InOut(at, _) => at,
                    Arg::Value(_) => 0,
                };
                assert!(last < 6, "{number}");
            }
        }
    }
}
