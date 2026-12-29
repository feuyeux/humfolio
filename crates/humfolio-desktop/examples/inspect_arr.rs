use humfolio_core::{*,quantize::*,arrange::*};
use humfolio_infer::*;
use humfolio_media::*;
use humfolio_synth::*;
fn main() {
 let pcm:Vec<_>=std::fs::read(std::env::args().nth(1).unwrap()).unwrap().chunks_exact(4).map(|a|f32::from_le_bytes(a.try_into().unwrap())).collect();
 let frame_count=pcm.len() as u64;
 let clip=prepare_clip_selection(&DecodedAudio{channels:1,sample_rate:SAMPLE_RATE,frame_count,interleaved:pcm},"p","c",0,frame_count,OriginKind::Recorded,0).unwrap();
 let out=LocalYinTranscriber.transcribe(&clip,&ModelConfig::default(),&false.into()).unwrap();
 let trim=clip.trimmed_leading_silence_frames;
 println!("{} notes; trim {}ms; {:?}",out.raw_notes.len(),trim/48,clip.quality);
 for (i,n) in out.raw_notes.iter().enumerate() {
  let samples=&clip.clip_pcm_48k[n.start_frame as usize..n.end_frame as usize];
  let rms=(samples.iter().map(|x|x.powi(2)).sum::<f32>()/samples.len() as f32).sqrt();
  let prev=i.checked_sub(1).map_or(n, |k|&out.raw_notes[k]);
  let first=((n.start_frame-trim)/480).saturating_sub(2) as usize;
  let last=((n.end_frame-trim)/480).saturating_sub(2) as usize;
  let track=&out.frame_f0_hz[first..last];
  let mut detail=String::new();
  for (j, &hz) in track.iter().enumerate().step_by(2) {
    if hz<300. {continue;}
    let w=&clip.analysis_mono_16k[(first+j)*160..];
    let diff=|k:usize| (0..640).map(|a|(w[a]-w[a+k]).powi(2)).sum::<f32>();
    let lag=16000./hz;
    let period=|multiple:f32| (lag*multiple).round() as usize;
    let power=w[..640].iter().map(|x|x*x).sum::<f32>()*2.;
    let a=diff(period(1.))/power;let b=diff(period(2.))/power;
    let odd=[0.5,1.5,2.5].into_iter().map(|m|{
     let mut re=0.;let mut im=0.;
     for (idx,x) in w[..640].iter().enumerate(){
       let phi=std::f32::consts::TAU*idx as f32;
       let y=x*(1.-(phi/640.).cos());
       re+=y*(phi/lag*m).cos();im+=y*(phi/lag*m).sin();
     }
     (re*re+im*im)/power/160.
    }).sum::<f32>();
    detail+=&format!(" {:.0}/{:.0}/{:.1}",a*1000.,b*1000.,odd*100.);
  }
  println!("{:2} {:5} gap{:3} len{:4} p{:4.1} rms{:4.0} {:?} {}",i,n.start_frame/48,n.start_frame.saturating_sub(prev.end_frame)/48,(n.end_frame-n.start_frame)/48,n.continuous_pitch,1000.*rms,n.doubt_reasons,detail);
 }
 let q=quantize_raw_notes("p","d","c",&out.raw_notes,&QuantizeOptions{override_bpm:std::env::var("PROBE_BPM").ok().and_then(|v|v.parse().ok()),override_meter:Some(Meter::FourFour),allow_sixteenth_grid:true,..Default::default()}).unwrap();
 let mel=Melody::lock_from_draft(&q.draft,"m".into(),1,0).unwrap();
 let arr=generate_arrangement(&mel,&ArrangeParams{style:Style::AcousticGuitar,seed:2,arrangement_id:"a".into(),fixed_bars:vec![],target_bars:vec![],parent:None,created_at:0}).unwrap();
 println!("bpm {} key {:?} bars {} chords {:?}",mel.bpm(),estimate_key_signature(&mel),arr.chords.len(),arr.chords.iter().map(|c|c.chord.display_name(false)).collect::<Vec<_>>());
 for tr in &arr.tracks {
  let off=tr.events.iter().filter(|e|!arr.chords[e.bar_index as usize-1].chord.pitch_classes().contains(&(e.pitch%12))).count();
  println!("{:?} {} events, {} non-chord",tr.role,tr.events.len(),off);
 }
 for bus in [MixBusMode::GuideAudition,MixBusMode::PureBacking] {
 let render=render_arrangement_offline(&mel,&arr,PlaybackMode::SteadyTempo,bus,None,None,1,None,None).unwrap();
 println!("{bus:?} peak {} rms {}",render.peak_abs,render.rms_db);
 }
 let lead=render_melody_only_offline(&mel,PlaybackMode::SteadyTempo,None,LeadTimbre::Piano,None,None).unwrap();
 println!("lead peak {} rms {}",lead.peak_abs,lead.rms_db);
}
