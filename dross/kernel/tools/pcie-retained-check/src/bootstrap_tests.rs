use crate::{board::pcie_dma::bootstrap,object::Object};
use std::{vec::Vec,string::String};
/// The pinned J413 tree (sha256 b1ad35f2...): fixtures/t8112-j413.dtb, or DROSS_PCIE_TEST_DTB as qualify.py passes it.
fn dtb()->Vec<u8>{
 let path=std::env::var("DROSS_PCIE_TEST_DTB").unwrap_or_else(|_|concat!(env!("CARGO_MANIFEST_DIR"),"/fixtures/t8112-j413.dtb").into());
 std::fs::read(&path).unwrap_or_else(|e|panic!("bootstrap DTB fixture {path}: {e}"))
}
/// Clears the legacy groups a registry test registered, even when it fails, so one failure does not leave
/// conflicting groups that refuse every later PCIe reservation.
struct ClearGroups;
impl Drop for ClearGroups{fn drop(&mut self){crate::dart_groups::GROUPS.lock().groups.clear();}}
fn collect(bytes:&[u8])->(String,Vec<crate::object::Entry>){let t=fdt::Fdt::new(bytes).unwrap();let mut s=String::new();let mut h=Vec::new();bootstrap::resources(&t,&mut s,&mut h);(s,h)}
fn word(b:&[u8],at:usize)->usize{u32::from_be_bytes(b[at..at+4].try_into().unwrap())as usize}
fn put(b:&mut[u8],at:usize,value:usize){b[at..at+4].copy_from_slice(&(value as u32).to_be_bytes())}
/// Inserts a first property at one exact node; preserves all original source
/// bytes/properties and records a deliberate ordinary-RAM malformed mutation.
fn property(bytes:&[u8],path:&str,key:&str,value:&[u8])->Vec<u8>{
 let a=word(bytes,8);let strings=word(bytes,12);let n=word(bytes,36);let ns=word(bytes,32);
 let mut at=a;let mut names=Vec::<String>::new();let mut insertion=None;
 while at<a+n{let token=word(bytes,at);at+=4;match token{
  1=>{let end=at+bytes[at..].iter().position(|v|*v==0).unwrap();names.push(std::str::from_utf8(&bytes[at..end]).unwrap().into());at=(end+4)&!3;
   let name=format!("/{}",names.iter().skip(1).map(String::as_str).collect::<Vec<_>>().join("/"));if name==path{insertion=Some(at);break}}
  2=>{names.pop();},3=>{let length=word(bytes,at);at+=8;at=(at+length+3)&!3;},4=>{},9=>break,_=>panic!("FDT token")
 }}
 let at=insertion.expect("exact mutation node");let mut extra=Vec::new();extra.extend(3u32.to_be_bytes());extra.extend((value.len()as u32).to_be_bytes());extra.extend((ns as u32).to_be_bytes());extra.extend(value);while extra.len()%4!=0{extra.push(0)}
 let mut out=bytes[..at].to_vec();out.extend(&extra);out.extend(&bytes[at..a+n]);let strings_at=out.len();out.extend(&bytes[strings..strings+ns]);out.extend(key.as_bytes());out.push(0);
 let total=out.len();put(&mut out,4,total);put(&mut out,12,strings_at);put(&mut out,32,ns+key.len()+1);put(&mut out,36,n+extra.len());out
}
#[test]fn actual_bootstrap_emits_exact_capsule_and_single_restricted_resource(){
 let _clear=ClearGroups;
 let conflicts=[(0x681008000,0,111),(0x681008000,15,111),(0x681007000,2,111),(0x68100b000,2,111),(0x300000000,0,781),(0x300000000,0,782),(0x300000000,0,793),(0x300000000,0,824)];
 for (base,sid,irq) in conflicts {
  crate::dart_groups::register_asc(0,(base,sid),irq).unwrap();
  assert!(collect(&dtb()).1.is_empty(),"preexisting legacy PCIe conflict");
  assert!(!crate::dart_groups::reserve_pcie(&crate::tests::j413_geometry()));
  crate::dart_groups::GROUPS.lock().groups.clear();
 }
 let ordinary=crate::dart_groups::register_asc(0,(0x300000000,0),111).unwrap();
 let(s,h)=collect(&dtb());assert_eq!(s,"@hardware/apple-pcie-dma\n@hardware/apple-pcie-cold-deny\n");assert_eq!(h.len(),2);
 let Object::Resource(cold)=&h[1].object else{panic!("exact cold resource")};assert!(matches!(cold.kind,crate::resource::Kind::PcieColdDeny));assert_eq!((cold.base,cold.size,h[1].rights),(dross_abi::pcie_cold_deny::SCOPE,1,0x13));assert_eq!(cold.sub(cold.base,1).err(),Some(dross_abi::Error::AccessDenied));
 let Object::Channel(c)=&h[0].object else{panic!("channel")};let m=c.take();assert_eq!(m.data,crate::board::pcie_dma::capsule::DESCRIPTION.as_bytes());assert_eq!(m.handles.len(),1);
 for (base,sid,irq) in conflicts {
  assert!(crate::dart_groups::register_asc(0,(base,sid),irq).is_err(),"later legacy PCIe conflict");
  assert!(crate::dart_groups::register(0,0,None,[(base,sid),(0x400000000,0)],irq).is_err());
 }
 assert!(crate::dart_groups::lookup(ordinary).is_ok());
 assert!(crate::dart_groups::register_asc(0,(0x68100c000,0),792).is_ok());
 assert!(crate::dart_groups::register_asc(0,(0x681004000,0),825).is_ok());
 // SIO and PCIe reservations coexist without acquiring either native owner.
 assert!(crate::dart_groups::reserve_sio());
 assert!(crate::dart_groups::pcie_available(&crate::tests::j413_geometry()));
 assert_eq!(m.handles[0].rights,0x33);let Object::Resource(r)=&m.handles[0].object else{panic!("resource")};assert!(matches!(r.kind,crate::resource::Kind::SocDma));assert_eq!((r.base,r.size),(0x81120001,1));
 let text=std::str::from_utf8(&m.data).unwrap();assert_eq!(text.lines().filter(|l|!l.starts_with('@')).count(),13);
}
#[test]fn malformed_present_status_and_wrong_power_graph_never_register_or_grant(){
 let b=dtb();let tree=fdt::Fdt::new(&b).unwrap();let pmgr=tree.all_nodes().find(|n|n.reg().is_some_and(|mut r|r.next().is_some_and(|r|r.starting_address as u64==0x23b700000))).unwrap();
 let mut nodes=vec!["/".into(),"/soc".into(),"/soc/pcie@690000000".into(),"/soc/pcie@690000000/pci@0,0".into(),"/soc/pcie@690000000/pci@0,0/wifi@0,0".into(),"/soc/pcie@690000000/pci@0,0/bluetooth@0,1".into(),"/soc/iommu@681008000".into(),"/soc/pinctrl@23c100000".into(),format!("/soc/{}",pmgr.name)];
 for n in pmgr.children(){if n.reg().is_some_and(|mut r|r.next().is_some_and(|r|[0x198,0x1a8,0x348,0x400].contains(&(r.starting_address as u64)))){nodes.push(format!("/soc/{}/{}",pmgr.name,n.name))}}
 assert_eq!(nodes.len(),13);let before=crate::REGISTERED.load(::core::sync::atomic::Ordering::SeqCst);
 for path in &nodes{for raw in [b"\xff\0".as_slice(),b"disabled\0"]{let v=property(&b,path,"status",raw);assert!(collect(&v).1.is_empty(),"{path}")}}
 let gp=nodes.iter().find(|p|p.ends_with("@400")).unwrap();assert!(collect(&property(&b,gp,"power-domains",&0u32.to_be_bytes())).1.is_empty());
 let ref_path=nodes.iter().find(|p|p.ends_with("@198")).unwrap();let imx_path=nodes.iter().find(|p|p.ends_with("@1a8")).unwrap();
 for path in [ref_path,imx_path]{for raw in [&[][..],&[0,0,0,1][..]]{assert!(collect(&property(&b,path,"power-domains",raw)).1.is_empty(),"parent absence {path}")}}
 let gp_id=tree.find_node(gp).unwrap().property("phandle").unwrap().value;
 for raw in [&[][..],&[0,0,0][..],&[0,0,0,0,0,0,0,1][..]]{assert!(collect(&property(&b,gp,"phandle",raw)).1.is_empty(),"strict phandle length")}
 for raw in [&[0,0,0][..],&[0,0,0,0][..],&[0,0,0,0,0,0,0,1][..]]{assert!(collect(&property(&b,gp,"linux,phandle",raw)).1.is_empty(),"alias mismatch")}
 assert!(collect(&property(&b,ref_path,"phandle",gp_id)).1.is_empty(),"duplicate id");
 assert_eq!(crate::REGISTERED.load(::core::sync::atomic::Ordering::SeqCst),before);
 // A source-correct optional alias is allowed; this is not a blanket denial.
 assert_eq!(collect(&property(&b,gp,"linux,phandle",gp_id)).1.len(),2);
}
#[test]fn every_kernel_or_exported_window_rejects_ram_overlap(){
 for(base,size)in[(0x681008000,16384),(0x23b700000,4096),(0x690100000,1<<20),(0x681000000,4096),(0x680084000,4096),(0x690000000,4096),(0x6c1000000,4096)]{
  *crate::OVERLAP.lock()=Some((base,size));assert!(collect(&dtb()).1.is_empty(),"{base:x}");*crate::OVERLAP.lock()=None;
 }
}
#[test]fn fixed_link_v6_has_six_original_windows_and_no_raw_dart(){
 let b=dtb();let t=fdt::Fdt::new(&b).unwrap();let i=crate::board::pcie_link_inventory::inspect(&t).unwrap();assert_eq!(crate::board::pcie_link_inventory::PROFILE,"j413-pcie-cold-link-v6");assert_eq!(crate::board::pcie_link_inventory::VERSION,6);
 assert_eq!(i.windows.map(|w|(w.name,w.base,w.writable)),[("port",0x681000000,true),("phy",0x680084000,true),("root",0x690000000,true),("wifi",0x690100000,true),("bluetooth",0x690101000,false),("bar0",0x6c1000000,false)]);
}
#[test]fn wifi_and_bluetooth_windows_and_msi_come_from_the_tree(){
 // The pinned J413 tree: ranges map bus c0000000 to CPU 6c0000000 (1 GiB); msi-ranges start at AIC 793 (32).
 let b=dtb();let t=fdt::Fdt::new(&b).unwrap();let i=crate::board::pcie_link_inventory::inspect(&t).unwrap();
 use crate::board::pcie_link_inventory as inv;
 assert_eq!((i.memory.bus,i.memory.cpu,i.memory.size),(0xc0000000,0x6c0000000,0x40000000));
 assert_eq!(i.wifi_msi,793);
 // The same windows as the literals they replace.
 assert_eq!(i.bar(inv::WIFI_BAR2),Some((0x6c0000000,0x1000000)));
 assert_eq!(i.bar(inv::WIFI_BAR0),Some((0x6c1000000,0x10000)));
 assert_eq!(i.bar(inv::BT_BAR2),Some((0x6c2000000,0x1000000)));
 assert_eq!(i.bar(inv::BT_BAR0),Some((0x6c3000000,0x100000)));
 assert_eq!(i.windows.iter().find(|w|w.name=="bar0").map(|w|w.base),Some(0x6c1000000));
 // A BAR that would leave the range is refused, not wrapped.
 assert_eq!(i.bar((0x40000000-0x1000,0x2000)),None);
}
#[test]fn pcie_group_geometry_comes_from_the_tree(){
 // The pinned J413 tree gives exactly the addresses and interrupts the DMA group used to hard-code.
 let b=dtb();let t=fdt::Fdt::new(&b).unwrap();let i=crate::board::pcie_link_inventory::inspect(&t).unwrap();
 let g=i.geometry;assert_eq!(g,crate::tests::j413_geometry());
 let windows:Vec<(&str,u64)>=i.windows.iter().map(|w|(w.name,w.base)).collect();
 assert_eq!(windows,[("port",0x681000000),("phy",0x680084000),("root",0x690000000),("wifi",0x690100000),("bluetooth",0x690101000),("bar0",0x6c1000000)]);
 assert_eq!(g.bus_config(),(0x690100000,1<<20));
 let sources:Vec<u32>=g.sources().collect();assert_eq!(sources.len(),34);assert_eq!(&sources[..3],&[781,782,793]);assert_eq!(sources[33],824);
 for s in [781,782,793,824]{assert!(g.owns_irq(s),"{s}")}
 for s in [780,783,792,825]{assert!(!g.owns_irq(s),"{s}")}
 assert!(g.is_msi(793)&&g.is_msi(824)&&!g.is_msi(782)&&!g.is_msi(825));
 assert!(g.overlaps_dart(0x681008000,1)&&g.overlaps_dart(0x68100bfff,1)&&!g.overlaps_dart(0x68100c000,1)&&!g.overlaps_dart(0x681004000,0x4000));
 assert!(g.owns_bdf(0x100)&&g.owns_bdf(0x1ff)&&!g.owns_bdf(0xff)&&!g.owns_bdf(0x200));
 // The AIC HW_STATE view reads the same two words with the masks it used to fix (0xfe006000, 0x01ffffff).
 let mut ram=vec![0u32;0x10000/4];
 let view=crate::aic_pcie::PcieFaultSources::new(ram.as_ptr() as u64,0x10000,1024,1024,g.sources()).unwrap();
 let word=(0x2000+4*1024+4*(1024/8))/4;
 for bit in 0..32{
  ram[word+24]=1<<bit;ram[word+25]=0;assert_eq!(view.asserted().is_some(),0xfe006000u32&(1<<bit)!=0,"word 24 bit {bit}");
  ram[word+24]=0;ram[word+25]=1<<bit;assert_eq!(view.asserted().is_some(),0x01ffffffu32&(1<<bit)!=0,"word 25 bit {bit}");
 }
}
