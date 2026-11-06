use pmderive::Hello;

#[derive(Hello)]
struct Thing;

fn main() {
    println!("{}; {}", Thing::hello(), env!("FROM_BUILD"));
}
