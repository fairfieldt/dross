// SPDX-License-Identifier: GPL-2.0-or-later
//! FDT-bound mapping-only authority; one-use trusted native boot premise.
use alloc::{string::String,sync::Arc,vec::Vec};
use crate::{ipc::{ChannelEnd,Message},object::{Entry,Object},resource::{Kind,Resource}};
use dross_abi::rights;
use super::{capsule,core::SCOPE,native};
use super::super::pcie_link_inventory as link;

fn enabled(node:&fdt::node::FdtNode<'_,'_>)->bool{
    node.property("status").is_none_or(|p|matches!(p.as_str(),Some("okay"|"ok")))
}
/// The new authority alone requires strict, globally unambiguous DT handles.
/// Old passive inventory behavior is not changed.
fn phandles_valid(tree:&fdt::Fdt<'_>)->bool{
    let mut ids=Vec::<u32>::new();
    for node in tree.all_nodes(){
        let Some(primary)=node.property("phandle")else{
            if node.property("linux,phandle").is_some(){return false}continue;
        };
        if primary.value.len()!=4{return false}
        let id=u32::from_be_bytes(primary.value.try_into().unwrap());
        if id==0||id==u32::MAX||ids.contains(&id)||ids.try_reserve(1).is_err(){return false}
        if node.property("linux,phandle").is_some_and(|p|p.value!=primary.value){return false}
        ids.push(id);
    }
    true
}
fn handle(node:&fdt::node::FdtNode<'_,'_>)->Option<u32>{
    let raw=node.property("phandle")?.value;
    Some(u32::from_be_bytes(raw.try_into().ok()?))
}
/// The inventory (read from the tree, pinned to J413 by its checks) if the PCIe group is admitted.
pub(super) fn admitted(tree:&fdt::Fdt<'_>)->Option<link::Inventory>{
    let inventory=link::inspect(tree).ok()?;
    checked(tree,&inventory).then_some(inventory)
}
fn checked(tree:&fdt::Fdt<'_>,inventory:&link::Inventory)->bool{
    let g=inventory.geometry;
    if !crate::iommu::pcie_available(&g){return false}
    let (bus,bus_bytes)=g.bus_config();
    if inventory.windows.iter().any(|w|crate::mem::overlaps_ram(w.base,4096))
        || crate::mem::overlaps_ram(g.dart.0,g.dart.1)
        || crate::mem::overlaps_ram(g.pmgr,4096)
        || crate::mem::overlaps_ram(bus,bus_bytes) {return false}
    // The older passive layout does not reject every malformed status. This
    // new authority checks every participant/dependency without changing it.
    for path in ["/","/soc","/soc/pcie@690000000","/soc/pcie@690000000/pci@0,0",
        "/soc/pcie@690000000/pci@0,0/wifi@0,0","/soc/pcie@690000000/pci@0,0/bluetooth@0,1"]{
        if !tree.find_node(path).is_some_and(|n|enabled(&n)){return false}
    }
    if !phandles_valid(tree){return false}
    let host=tree.find_node("/soc/pcie@690000000").unwrap();
    let port=tree.find_node("/soc/pcie@690000000/pci@0,0").unwrap();
    let reset=port.property("reset-gpios").unwrap().value;
    let reset_id=u32::from_be_bytes(reset[..4].try_into().unwrap());
    if !tree.find_phandle(reset_id).is_some_and(|n|enabled(&n)){return false}
    let mapping=host.property("iommu-map").unwrap().value;
    let id=u32::from_be_bytes(mapping[4..8].try_into().unwrap());
    if !tree.find_phandle(id).is_some_and(|n|enabled(&n)){return false}
    // Actual45 guard dependencies: PCIE_REF, IMX, APCIE, APCIE_GP. Each must
    // retain the exact PMGR parent/offset binding; no reset/power grant here.
    let Some(pmgr)=tree.all_nodes().find(|n|n.compatible().is_some_and(|c|c.all().any(|s|s=="apple,t8112-pmgr"))
        &&n.reg().is_some_and(|mut r|r.next().is_some_and(|r|r.starting_address as u64==0x23b700000&&r.size==Some(0x14000))&&r.next().is_none())) else{return false};
    if !enabled(&pmgr){return false}
    let mut ids=[0;4];
    for (index,(offset,label)) in [(0x198,"pcie_ref"),(0x1a8,"imx"),(0x348,"apcie"),(0x400,"apcie_gp")].into_iter().enumerate(){
        let mut matches=pmgr.children().filter(|n|n.reg().is_some_and(|mut r|r.next().is_some_and(|v|v.starting_address as u64==offset&&v.size==Some(4))&&r.next().is_none()));
        let Some(node)=matches.next()else{return false};
        if matches.next().is_some(){return false}
        if !enabled(&node)||!node.compatible().is_some_and(|c|c.all().any(|s|s=="apple,t8112-pmgr-pwrstate"))
            ||node.property("label").and_then(|p|p.as_str())!=Some(label)
            ||node.property("#power-domain-cells").map(|p|p.value)!=Some(0u32.to_be_bytes().as_slice()){return false}
        ids[index]=match handle(&node){Some(v)=>v,None=>return false};
    }
    let apcie_deps=[ids[1],ids[0]]; // pinned PMGR: IMX, PCIE_REF
    for (index,dependencies) in [(0,&[][..]),(1,&[][..]),(2,apcie_deps.as_slice()),(3,&ids[2..3])]{
        let node=tree.find_phandle(ids[index]).unwrap();
        if dependencies.is_empty(){if node.property("power-domains").is_some(){return false}continue}
        let Some(raw)=node.property("power-domains")else{return false};
        if raw.value.len()!=dependencies.len()*4||dependencies.iter().enumerate().any(|(i,id)|raw.value[i*4..i*4+4]!=id.to_be_bytes()){return false}
    }
    true
}
pub(crate) fn resources(tree:&fdt::Fdt<'_>,text:&mut String,handles:&mut Vec<Entry>){
    let Some(inventory)=admitted(tree) else{return};
    if !crate::iommu::reserve_pcie(&inventory.geometry){return}
    native::register(&inventory);
    let (producer,consumer)=ChannelEnd::pair();
    let grants=alloc::vec![Entry::with_rights(Object::Resource(Arc::new(Resource{kind:Kind::SocDma,base:SCOPE,size:1})),rights::READ|rights::WRITE|rights::DUPLICATE|rights::TRANSFER)];
    // DUPLICATE: init gives each start its own copy. Only one domain is ever created from it (owner.rs).
    producer.write(Message::new(capsule::DESCRIPTION.as_bytes().to_vec(),grants)).unwrap_or_else(|_|panic!("PCIe initial DMA capsule"));
    text.push_str("@hardware/apple-pcie-dma\n");
    handles.push(Entry::new(Object::Channel(consumer)));
    text.push_str("@hardware/apple-pcie-cold-deny\n");
    handles.push(Entry::with_rights(Object::Resource(Arc::new(Resource{kind:Kind::PcieColdDeny,base:dross_abi::pcie_cold_deny::SCOPE,size:1})),rights::READ|rights::WRITE|rights::TRANSFER));
}
