--  The thread's main loop: read frames, read their records, keep the tracks and the alerts, write
--  a block for each second of input time (SPEC DIS-1 to DIS-5, DIS-40, DIS-51).
--

with Dis_Frames;

--  REQ: OA-DIS-024
--  REQ: OA-DIS-025
package Dis_Run
  with SPARK_Mode
is
   --  Runs to the end of the input. Code is the exit status: 0 when the stream ended on purpose,
   --  2 for a command line that is refused (no stream is written), 1 when the output failed.
   procedure Main (Code : out Natural)
   with Pre => Dis_Frames.Start <= Dis_Frames.Fill;

end Dis_Run;
