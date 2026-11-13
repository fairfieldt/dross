// SPDX-License-Identifier: GPL-2.0-or-later
//! Restricted private clients of the sole SMC owner; no raw hardware authority.
#![no_std]
pub mod lid;
pub mod notify;
pub mod radio;
pub mod restart;
