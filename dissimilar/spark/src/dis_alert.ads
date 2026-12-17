--  The conflict alert of the thread (SPEC DIS-30 to DIS-38): each cycle the confirmed airborne
--  tracks are gridded in cells of 1.5 degrees, the pairs of a cell and its eight neighbours are
--  tested over the 120 s horizon, and the pairs in conflict are merged into the table of alerts.
--

with Dis_Types;    use Dis_Types;
with Dis_Conflict; use Dis_Conflict;
with Dis_Tracker;

--  REQ: OA-DIS-026
--  REQ: OA-DIS-027
--  REQ: OA-DIS-028
--  REQ: OA-DIS-025
package Dis_Alert
  with SPARK_Mode
is
   --  DIS-35: at most this many pairs are considered in a cycle.
   Pair_Budget : constant := 524_288;

   --  The table of alerts held. The spec states no limit; this one is 8 times the most pairs the
   --  recorded hour held at once. A cycle that cannot hold a pair it must open is incomplete.
   Max_Alerts : constant := 65_536;

   --  The pairs found in conflict in one cycle, before they are merged into the alerts.
   Max_Conflicts : constant := 65_536;

   --  DIS-34: one alert of a pair, held until 120 s after the last cycle in which the pair was in
   --  conflict. First is the cycle that opened it, Last the last cycle in conflict.
   type Alert is record
      A, B  : Addr_T := 0;               --  A less than B
      First : Time_Ms := 0;
      Last  : Time_Ms := 0;
      Ttl   : I64 range 0 .. Horizon_Ms := 0;   --  to the first conflicting segment when opened
   end record;

   type Alert_Array is array (Positive range <>) of Alert;

   Alerts      : Alert_Array (1 .. Max_Alerts);
   Alert_Count : Natural range 0 .. Max_Alerts := 0;

   --  What the last cycle did, for the health line (FORMAT.md).
   subtype Pair_Count is Natural range 0 .. Pair_Budget;
   type Stats is record
      Tracks       : Natural range 0 .. Dis_Tracker.Max_Tracks := 0;  --  confirmed airborne tracks tested
      Considered   : Pair_Count := 0;  --  pairs of a cell and its neighbours
      Tested       : Pair_Count := 0;  --  those the horizon box did not clear
      In_Conflict  : Pair_Count := 0;  --  found in conflict, the 1200 ones included
      Vfr          : Pair_Count := 0;  --  of those, two aircraft on 1200
      Not_Scanned  : Natural range 0 .. Dis_Tracker.Max_Tracks := 0;  --  left out when the budget was spent
      Incomplete   : Boolean := False;
      Open         : Natural range 0 .. Max_Alerts := 0;   --  alerts shown
      Held         : Natural range 0 .. Max_Alerts := 0;   --  alerts held and not shown
   end record;

   Last_Stats : Stats;

   --  Run one cycle at the cycle time with the run's minima: updates the alerts.
   procedure Run (Cycle : Time_Ms; M : Minima);

   --  Forget every alert (the clock moved: DIS-4), counting them closed.
   procedure Clear;

end Dis_Alert;
