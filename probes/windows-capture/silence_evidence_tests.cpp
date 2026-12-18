// PC audio is "silent" only when the render endpoint's peak meter says so. An
// empty delivery queue is also what a starved capture thread looks like, and
// treating that delay as silence moves the recording's frontier past audio that
// is still to arrive. These tests run the evidence in virtual time.
#include "silence_evidence.h"
#include <iostream>
#include <stdexcept>
#include <string>

using product::SilenceEvidence;
static void require(bool ok,const char* message){if(!ok)throw std::runtime_error(message);}
constexpr std::uint64_t ms=10000,second=10000000,period=100000;

// Reads the meter every `step` from `from` to `to`, with `peak` as its value.
static void meter(SilenceEvidence& evidence,std::uint64_t from,std::uint64_t to,float peak,std::uint64_t step=10*ms){
  for(auto at=from;at<=to;at+=step)evidence.read(at,peak);
}

static void delay_is_not_silence_while_the_meter_reports_sound(){
  SilenceEvidence evidence(0);
  evidence.delivered(1*second);
  meter(evidence,1*second,3*second,0.3f);
  // 2 s without delivery but the endpoint is still playing: wait.
  require(evidence.allowed(3*second,3*second)==1*second,"late delivery was taken for silence");
  require(evidence.overrides()==0,"an override was counted while waiting");
}

static void a_silent_meter_lets_the_frontier_follow_it_but_not_beyond_what_was_read(){
  SilenceEvidence evidence(0);
  evidence.delivered(1*second+500*ms);                  // the last packet ended at 1.5 s
  meter(evidence,1*second,1*second+500*ms,0.3f);       // sound until 1.5 s
  meter(evidence,1*second+510*ms,2*second,0.0f);        // then silent, read every 10 ms
  const auto allowed=evidence.allowed(2*second,5*second);
  require(allowed==2*second,"verified silence did not advance to the last silent reading");
  require(evidence.allowed(2*second,1*second+700*ms)==1*second+700*ms,"the frontier went past what the caller proposed");
}

static void silence_that_starts_after_the_audio_ended_is_not_verified_for_the_time_in_between(){
  SilenceEvidence evidence(0);
  evidence.delivered(1*second);
  // Sound is playing but undelivered between 1 s and 1.5 s; silent from 1.5 s on.
  meter(evidence,1*second,1*second+490*ms,0.2f);
  meter(evidence,1*second+500*ms,2*second,0.0f);
  require(evidence.allowed(2*second,2*second)==1*second,"silence verified only from 1.5 s covered the undelivered 1.0-1.5 s");
}

static void readings_that_come_too_late_do_not_cover_the_time_between_them(){
  SilenceEvidence evidence(0);
  evidence.delivered(1*second);
  evidence.read(1*second+5*ms,0.0f);
  evidence.read(1*second+15*ms,0.0f);
  // The capture thread was away for 300 ms (a loaded PC): the meter was not read in between.
  evidence.read(1*second+315*ms,0.0f);
  require(evidence.allowed(1*second+315*ms,2*second)==1*second,"an unobserved 300 ms was counted as silent");
  // After the gap, silence is observed again from the next period; it does not cover back to the delivered audio.
  meter(evidence,1*second+325*ms,1*second+500*ms,0.0f);
  require(evidence.allowed(1*second+500*ms,2*second)==1*second,"a gap in the readings was bridged");
}

static void a_stuck_meter_cannot_stall_the_recording_for_ever(){
  SilenceEvidence evidence(0);
  evidence.delivered(1*second);
  meter(evidence,1*second,7*second,0.5f);
  require(evidence.allowed(5*second+500*ms,5*second+500*ms)==1*second,"override came before the limit");
  const auto allowed=evidence.allowed(6*second+5*ms,6*second);
  require(allowed==6*second&&evidence.overrides()==1,"a meter that never goes quiet stalled the recording past 5 s");
  require(evidence.allowed(6*second+10*ms,6*second+10*ms)==6*second+10*ms&&evidence.overrides()==1,"one episode counted twice");
  evidence.delivered(6*second+100*ms);
  meter(evidence,6*second+100*ms,6*second+200*ms,0.5f);
  evidence.allowed(12*second,12*second);
  require(evidence.overrides()==2,"a new episode was not counted");
}

static void an_unreadable_meter_keeps_the_old_basis(){
  SilenceEvidence unread(0);
  unread.delivered(1*second);
  require(unread.allowed(2*second,2*second)==2*second,"a meter that was never read changed the observation");
  SilenceEvidence failed(0);
  failed.delivered(1*second);failed.read(1*second+10*ms,0.4f);failed.read(1*second+20*ms,std::nullopt);
  require(failed.allowed(3*second,3*second)==3*second&&!failed.readable(),"an unreadable meter blocked the recording");
}

static void nothing_before_the_endpoint_opened_is_waited_for(){
  SilenceEvidence evidence(10*second);
  meter(evidence,10*second,10*second+300*ms,0.0f);
  require(evidence.allowed(10*second+300*ms,10*second+250*ms)==10*second+250*ms,"a silent endpoint was never verified from its opening");
  require(evidence.allowed(10*second+300*ms,5*second)==5*second,"a proposal before the opening was changed");
}

int main(){try{
  delay_is_not_silence_while_the_meter_reports_sound();
  a_silent_meter_lets_the_frontier_follow_it_but_not_beyond_what_was_read();
  silence_that_starts_after_the_audio_ended_is_not_verified_for_the_time_in_between();
  readings_that_come_too_late_do_not_cover_the_time_between_them();
  a_stuck_meter_cannot_stall_the_recording_for_ever();
  an_unreadable_meter_keeps_the_old_basis();
  nothing_before_the_endpoint_opened_is_waited_for();
  std::cout<<"silence evidence: delay is not silence, verified silence, gaps in readings, 5 s override and unreadable meter passed\n";
  return 0;
}catch(const std::exception& error){std::cerr<<error.what()<<'\n';return 1;}}
