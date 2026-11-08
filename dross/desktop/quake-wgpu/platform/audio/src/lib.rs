//! Temporary sound decoding adapter. Playback output is not implemented yet.
use std::{io::{Read,Seek},marker::PhantomData};
#[derive(Clone)] pub struct OutputStreamHandle;
pub struct OutputStream;
impl OutputStream {pub fn headless()->(Self,OutputStreamHandle){(Self,OutputStreamHandle)}}
pub mod decoder {pub type DecoderError=hound::Error;}
#[derive(Clone)] pub struct Decoder<R>{samples:std::sync::Arc<Vec<f32>>,at:usize,_marker:PhantomData<R>}
impl<R:Read+Seek> Decoder<R>{pub fn new(reader:R)->Result<Self,decoder::DecoderError>{let mut wav=hound::WavReader::new(reader)?;let spec=wav.spec();let samples=match spec.sample_format{hound::SampleFormat::Int=>wav.samples::<i32>().map(|x|x.map(|x|x as f32/(1u64<<(spec.bits_per_sample-1))as f32)).collect::<Result<Vec<_>,_>>()?,hound::SampleFormat::Float=>wav.samples::<f32>().collect::<Result<Vec<_>,_>>()?};Ok(Self{samples:std::sync::Arc::new(samples),at:0,_marker:PhantomData})}}
impl<R> Iterator for Decoder<R>{type Item=f32;fn next(&mut self)->Option<f32>{let value=self.samples.get(self.at).copied();self.at+=usize::from(value.is_some());value}}
pub mod source {pub type Buffered<S>=S;#[derive(Clone)]pub struct SamplesConverter<S,T>{pub source:S,pub marker:std::marker::PhantomData<T>}impl<S:Iterator<Item=f32>,T> Iterator for SamplesConverter<S,T>{type Item=f32;fn next(&mut self)->Option<f32>{self.source.next()}}}
pub trait Source:Iterator<Item=f32>+Sized{fn convert_samples<T>(self)->source::SamplesConverter<Self,T>{source::SamplesConverter{source:self,marker:PhantomData}}fn buffered(self)->Self{self}fn repeat_infinite(self)->Self{self}}
impl<S:Iterator<Item=f32>> Source for S{}
pub struct Sink;
impl Sink{pub fn try_new(_: &OutputStreamHandle)->Result<Self,std::io::Error>{Ok(Self)}pub fn append<S:Source>(&self,_:S){}pub fn set_volume(&self,_:f32){}pub fn empty(&self)->bool{true}pub fn pause(&self){}pub fn play(&self){}}
