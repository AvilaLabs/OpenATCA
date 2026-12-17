--  The thread's clock, its cycles and its output lines (SPEC DIS-4, DIS-40 to DIS-42; the
--  format is FORMAT.md, version DIS2).
--

with Dis_Types;    use Dis_Types;
with Dis_Report;   use Dis_Report;
with Dis_Conflict; use Dis_Conflict;

--  REQ: OA-DIS-024
--  REQ: OA-DIS-025
package Dis_Engine
  with SPARK_Mode
is
   --  DIS-4: a report more than 300 s from the clock is a clock fault; 50 in a row on the same
   --  side and within 300 s of each other move the clock.
   Clock_Window_Ms : constant := 300_000;
   Fault_Moves     : constant := 50;

   Cycle_Ms : constant := 1_000;

   --  The last cycle time there is room for in the range of times.
   Last_Time : constant := 2**44 - 2 * Cycle_Ms;

   --  The wall-clock facts of the moment the cycle is written, given by the driver.
   type Wall_Info is record
      Wall_Ms      : I64 range 0 .. 2**50 := 0;
      Input_Age_Ms : I64 range 0 .. 2**50 := 0;
      Cycle_Us     : I64 range 0 .. 2**50 := 0;
   end record;

   Clock_Set  : Boolean := False;
   Clock      : Time_Ms := 0;            --  the latest report time
   Next_Cycle : Time_Ms := 0;            --  the next cycle to write
   Last_Cycle : Time_Ms := 0;            --  the last written, 0 before the first
   Cycles     : Natural := 0;            --  cycles written

   Run_Minima : Minima;

   --  Starts a run with the minima and writes the first two lines of the stream into Dis_Out.
   procedure Init (M : Minima);

   type Verdict is (Refused, Proceed);

   --  DIS-3 and DIS-4: counts the report and decides whether it is read: its address, source and
   --  stale flag, then the clock. A report that proceeds is the clock's, and the cycles before
   --  it are due.
   procedure Pre_Check (R : Report; V : out Verdict);

   --  A cycle is due before the report with this time is read: DIS-40, a cycle for second T holds
   --  every report with time at most T and none after it.
   function Cycle_Due (T : Time_Ms) return Boolean
   is (Clock_Set and then Next_Cycle < T and then Next_Cycle <= Last_Time);

   --  A cycle is due when the input has ended: every whole second up to the one that holds the
   --  last report, so that every report is in the block of some cycle.
   function Cycle_Due_At_End return Boolean
   is (Clock_Set and then Next_Cycle - Clock < Cycle_Ms and then Next_Cycle <= Last_Time);

   --  Writes the block of the next cycle into Dis_Out (replacing what it held).
   procedure Emit_Cycle (W : Wall_Info)
   with Pre => Next_Cycle <= Last_Time, Post => Cycles >= Cycles'Old;

   --  Writes a heartbeat line into Dis_Out (replacing what it held).
   procedure Write_Heartbeat (W : Wall_Info);

   --  Writes the closing line into Dis_Out (replacing what it held).
   procedure Write_End (Reason : String);

end Dis_Engine;
