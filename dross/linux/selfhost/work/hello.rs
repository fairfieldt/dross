use std::{sync::mpsc, thread};

fn main() {
    let (sender, receiver) = mpsc::channel();
    let threads: Vec<_> = (0..8)
        .map(|i| {
            let sender = sender.clone();
            thread::spawn(move || sender.send((0..1000u64 * (i + 1)).sum::<u64>()).unwrap())
        })
        .collect();
    drop(sender);
    threads.into_iter().for_each(|t| t.join().unwrap());
    let sum = receiver.iter().sum::<u64>();
    assert_eq!(sum, 101982000);
    println!("hello from dross, sum {sum}");
}
