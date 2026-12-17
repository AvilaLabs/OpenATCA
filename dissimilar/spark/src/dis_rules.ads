--  The timing rules of the alert and of the Mode 3/A code, as functions with contracts
--  (SPEC DIS-12b, DIS-34, DIS-37).
--

with Dis_Types; use Dis_Types;

--  REQ: OA-DIS-027
--  REQ: OA-DIS-028
--  REQ: OA-DIS-025
package Dis_Rules
  with SPARK_Mode
is
   --  DIS-34: an alert is held 120 s after the last cycle in which its pair was in conflict, and
   --  shown for 3 s after it, the 3 s exclusive.
   Hold_Ms : constant := 120_000;
   Show_Ms : constant := 3_000;

   --  DIS-12b: a track counts a code for 36 s after the report that gave it, the edge inclusive.
   Code_Ms : constant := 36_000;

   --  DIS-37: the VFR code.
   Vfr_Code : constant := 1200;

   --  The alert is shown (listed as a P record) in the cycle: its pair is in conflict in it
   --  (Last = Cycle) or was in the last 3 s, not including the 3rd.
   function Is_Shown (Last, Cycle : Time_Ms) return Boolean
   is (Cycle - Last >= 0 and then Cycle - Last < Show_Ms);

   --  The pair is in conflict in this cycle (its alert says "now").
   function Is_Now (Last, Cycle : Time_Ms) return Boolean
   is (Last = Cycle);

   --  The alert is closed in the cycle: more than 120 s since its pair was last in conflict.
   function Is_Expired (Last, Cycle : Time_Ms) return Boolean
   is (Cycle - Last > Hold_Ms);

   --  What is shown is always held: the display hold is inside the identity hold, so a pair
   --  that is shown is never one whose alert has closed.
   procedure Lemma_Shown_Is_Held (Last, Cycle : Time_Ms)
   with Ghost,
        Post => (if Is_Shown (Last, Cycle) then not Is_Expired (Last, Cycle));

   --  A shown alert is either now or within the last 3 s: no alert is shown for a pair that left
   --  conflict at or before 3 s ago.
   procedure Lemma_Not_Shown_After_Hold (Last, Cycle : Time_Ms)
   with Ghost,
        Post => (if Cycle - Last >= Show_Ms then not Is_Shown (Last, Cycle));

   --  DIS-12b: the code a track holds counts in a cycle.
   function Code_Counts (Known : Boolean; Code_Time, Cycle : Time_Ms) return Boolean
   is (Known and then Cycle - Code_Time >= 0 and then Cycle - Code_Time <= Code_Ms);

   --  DIS-37: the pair raises no alert when both tracks count a code and both codes are 1200.
   function Raises_No_Alert
     (A_Counts, B_Counts : Boolean; A_Code, B_Code : Natural) return Boolean
   is (A_Counts and then B_Counts and then A_Code = Vfr_Code and then B_Code = Vfr_Code);

end Dis_Rules;
