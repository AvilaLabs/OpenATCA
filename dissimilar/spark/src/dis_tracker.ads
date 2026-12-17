--  The track table and the tracker (SPEC DIS-10 to DIS-19). Tracks are keyed by the Mode S
--  address and kept in a table ordered by address, so a lookup is a binary search and the
--  published tracks come out in order. Everything is an integer.
--

with Dis_Types;  use Dis_Types;
with Dis_Report; use Dis_Report;

--  REQ: OA-DIS-024
--  REQ: OA-DIS-025
package Dis_Tracker
  with SPARK_Mode
is
   --  DIS-18: the table holds 8,192 tracks.
   Max_Tracks : constant := 8_192;

   --  DIS-16: a track with no accepted report for 5 s coasts, for 60 s it is dropped.
   Coast_Ms : constant := 5_000;
   Drop_Ms  : constant := 60_000;

   --  DIS-15: a tentative track is confirmed by a second accepted report within 60 s.
   Confirm_Ms : constant := 60_000;

   --  DIS-12: values of a report that are absent are taken from the last report within 120 s.
   Carry_Ms : constant := 120_000;

   type Track_Status is (Tentative, Confirmed);

   --  A value last seen in a report, with the time of that report.
   type Carried is record
      Value : Natural range 0 .. 255 := 255;   --  255 none
      Time  : Time_Ms := 0;
   end record;

   subtype Hw_Pos_T is I64 range 0 .. 100_000_000;
   subtype Hw_Vel_T is I64 range 0 .. 2**28;
   subtype Rate_T is I64 range -1_000_000 .. 1_000_000;

   type Track is record
      Addr       : Addr_T := 0;
      Status     : Track_Status := Tentative;
      Ground     : Boolean := False;
      Time       : Time_Ms := 0;            --  of the last accepted report
      First_Time : Time_Ms := 0;            --  of the first report of this track
      Lat        : Lat_E7 := 0;
      Lon        : Lon_E7 := 0;
      Ve, Vn     : Mmps := 0;               --  mm/s
      Hw_Pos     : Hw_Pos_T := 0;           --  position half-width at Time, mm
      Hw_Vel     : Hw_Vel_T := 0;           --  velocity half-width, mm/s
      Alt_Known  : Boolean := False;
      Alt        : Mft := 0;                --  thousandths of a foot at Time
      Vr         : Rate_T := 0;             --  ft/min
      Rate_Hw    : I64 range 0 .. 1_000 := 0;  --  ft/min
      Nacp       : Carried;
      Nic        : Carried;
      Nacv       : Carried;
      Code_Known : Boolean := False;
      Code       : Natural range 0 .. 9_999 := 0;
      Code_Time  : Time_Ms := 0;
      Ch_Valid   : Boolean := False;        --  DIS-14: the one challenger
      Ch         : Report;
   end record;

   type Track_Array is array (Positive range <>) of Track;

   Table : Track_Array (1 .. Max_Tracks);
   Count : Natural range 0 .. Max_Tracks := 0;

   --  Forget every track.
   procedure Clear
   with Post => Count = 0;

   --  Read one report that has passed the reader and the clock (DIS-3, DIS-4 are the engine's).
   procedure Process (R : Report);

   --  Drop the tracks with no accepted report for 60 s, at the cycle time.
   procedure Expire (Cycle : Time_Ms)
   with Post => Count <= Count'Old;

   --  Time since the last accepted report, at the cycle time.
   function Age_At (T : Track; Cycle : Time_Ms) return Age_Ms
   is (Clamp (Cycle - T.Time, 0, Max_Age_Ms));

   --  A track coasts when no report has been accepted for 5 s (DIS-16): its age is 5 s or more.
   function Coasting (T : Track; Cycle : Time_Ms) return Boolean
   is (Age_At (T, Cycle) >= Coast_Ms);

   --  The position taken forward to the cycle time at the track's velocity.
   procedure Position_At (T : Track; Cycle : Time_Ms; Lat : out Lat_E7; Lon : out Lon_E7);

   --  The altitude in thousandths of a foot taken forward at the reported rate.
   function Altitude_At (T : Track; Cycle : Time_Ms) return Mft
   with Pre => T.Alt_Known;

   --  Position half-width at the cycle time, mm: the report's plus the velocity's times the age.
   function Hw_Pos_At (T : Track; Cycle : Time_Ms) return I64
   with Post => Hw_Pos_At'Result in 0 .. 2**37;

   --  Altitude half-width at the cycle time, in 1/60 thousandths of a foot.
   function Hw_Alt60_At (T : Track; Cycle : Time_Ms) return I64
   with Post => Hw_Alt60_At'Result in 0 .. 2**30;

end Dis_Tracker;
