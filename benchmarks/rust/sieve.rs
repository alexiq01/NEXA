fn main() { let n=100000usize; let mut f=vec![1u8;n];
 let mut p=2; while p*p<n { if f[p]==1 { let mut j=p*p; while j<n { f[j]=0; j+=p; } } p+=1; }
 println!("{}", f[2..].iter().map(|&x| x as i64).sum::<i64>()); }
