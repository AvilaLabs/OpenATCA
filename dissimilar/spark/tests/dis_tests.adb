pragma SPARK_Mode (Off);

--  Unit tests of the SPARK thread. Each procedure Test_* is one test, tagged with the requirement
--  it shows; the main program runs them all and exits 1 if one fails. The vectors and the
--  records of the real hour are checked by the scripts in this directory and by CI.

with Ada.Command_Line;
with Ada.Numerics.Long_Elementary_Functions;
with Ada.Strings.Fixed;
with Ada.Text_IO;
with Dis_Types;     use Dis_Types;
with Dis_Report;    use Dis_Report;
with Dis_Trig;      use Dis_Trig;
with Dis_Geo;       use Dis_Geo;
with Dis_Crc;
with Dis_Conflict;  use Dis_Conflict;
with Dis_Rules;     use Dis_Rules;
with Dis_Tracker;
with Dis_Alert;
with Dis_Frames;
with Dis_Ads;
with Dis_Out;
with Dis_Engine;

procedure Dis_Tests is

   Failures : Natural := 0;
   Runs     : Natural := 0;

   procedure Expect (Ok : Boolean; What : String) is
   begin
      if not Ok then
         Failures := Failures + 1;
         Ada.Text_IO.Put_Line ("FAIL: " & What);
      end if;
   end Expect;

   procedure Report_Test (Name : String; Before : Natural) is
   begin
      Runs := Runs + 1;
      Ada.Text_IO.Put_Line ((if Failures = Before then "pass " else "FAIL ") & Name);
   end Report_Test;

   --  A report of the aircraft N (address A00000 + N) at a position and time (ms).
   function Rep (N : Natural; T_Ms : Time_Ms; Lat, Lon : I64; Alt_Ft : I32 := 35_000;
                 Gs : Natural := 4_500; Trk : Natural := 900) return Report is
   begin
      return (Addr => 16#A0_0000# + I64 (N), Time => T_Ms, Lat => Lat, Lon => Lon,
              Alt_Known => True, Alt_Ft => Alt_Ft, Vel_Known => True, Gs => Gs, Trk => Trk,
              Nacp => 10, Nic => 9, Nacv => 4, Source => 0, others => <>);
   end Rep;

   procedure Reset is
   begin
      Dis_Report.Cnt := (others => <>);
      Dis_Tracker.Clear;
      Dis_Alert.Clear;
      Dis_Report.Cnt := (others => <>);
   end Reset;

   --  Trig and geo ----------------------------------------------------------------------------

   -- REQ: OA-DIS-024
   procedure Test_Trig_Table is
      use Ada.Numerics.Long_Elementary_Functions;
      Before : constant Natural := Failures;
      Worst  : I64 := 0;
      Pi     : constant := 3.14159_26535_89793;
   begin
      --  sin and cos against the library's value, to 4 parts in 10 million (OA-DIS-003)
      for A in Tenth loop
         declare
            X  : constant Long_Float := Long_Float (A) * Pi / 1800.0;
            Es : constant I64 := I64 (abs (Long_Float (Sin_Tenth (A)) - Sin (X) * Long_Float (One)));
            Ec : constant I64 := I64 (abs (Long_Float (Cos_Tenth (A)) - Cos (X) * Long_Float (One)));
         begin
            Worst := I64'Max (Worst, I64'Max (Es, Ec));
         end;
      end loop;
      Expect (Worst <= 430, "the table is within 4 parts in 10 million of the library"
              & " (worst" & I64'Image (Worst) & " of 2**30)");
      Expect (Sin_Tenth (0) = 0, "sin 0");
      Expect (Sin_Tenth (900) in One - 2 .. One, "sin 90 is 1");
      Expect (Sin_Tenth (2700) in -One .. -One + 2, "sin 270 is -1");
      Expect (abs (Sin_Tenth (300) - One / 2) <= 2, "sin 30 is a half");
      Expect (abs (Cos_Tenth (600) - One / 2) <= 2, "cos 60 is a half");
      Expect (Cos_E7 (0) = One, "cos 0");
      Expect (abs (Cos_E7 (600_000_000) - One / 2) <= 2, "cos 60 degrees from e7");
      Expect (abs (Cos_E7 (-600_000_000) - One / 2) <= 2, "cos is even");
      Expect (abs (Cos_E7 (3_600_000_000 + 600_000_000) - One / 2) <= 2, "cos is periodic");
      Report_Test ("trig table", Before);
   end Test_Trig_Table;

   -- REQ: OA-DIS-024
   procedure Test_Degree_Lengths is
      Before : constant Natural := Failures;
   begin
      --  WGS-84: a degree of latitude is 110,574 m at the equator and 111,694 m at the pole; a
      --  degree of longitude 111,320 m at the equator, 78,847 m at 45 degrees, 0 at the pole.
      Expect (abs (Lat_Scale (0) - 110_574_000) < 1_000, "lat degree at the equator");
      Expect (abs (Lat_Scale (900_000_000) - 111_694_000) < 1_000, "lat degree at the pole");
      Expect (abs (Lon_Scale (0) - 111_320_000) < 1_000, "lon degree at the equator");
      Expect (abs (Lon_Scale (450_000_000) - 78_847_000) < 1_000, "lon degree at 45 degrees");
      Expect (Lon_Scale (900_000_000) = Min_Lon_Scale, "lon degree at the pole is held up");
      --  displacing then measuring returns the displacement (to a centimetre)
      declare
         Lat : constant Lat_E7 := 300_000_000;
         Lon : constant Lon_E7 := -820_000_000;
         La  : constant Lat_E7 := Move_Lat (Lat, 10_000_000, Lat_Scale (Lat));
         Lo  : constant Lon_E7 := Move_Lon (Lon, 7_000_000, Lon_Scale (Lat));
      begin
         Expect (abs (North_Mm (Lat, La, Lat_Scale (Lat)) - 10_000_000) <= 12, "north offset");
         Expect (abs (East_Mm (Lon, Lo, Lon_Scale (Lat)) - 7_000_000) <= 12, "east offset");
      end;
      --  across the antimeridian
      Expect (Lon_Diff (1_790_000_000, -1_790_000_000) = 20_000_000, "the short way round");
      Expect (Move_Lon (1_799_999_999, 1_000_000, 111_000_000) in -1_800_000_000 .. -1_790_000_000,
              "a move across the antimeridian wraps");
      Report_Test ("degree lengths", Before);
   end Test_Degree_Lengths;

   -- REQ: OA-DIS-030
   procedure Test_Crc is
      Before : constant Natural := Failures;
      Check  : constant Byte_Array := (16#31#, 16#32#, 16#33#, 16#34#, 16#35#, 16#36#, 16#37#,
                                       16#38#, 16#39#);
   begin
      Expect (Dis_Crc.Crc32 (Check, 0, 8) = 16#CBF4_3926#, "CRC-32 of 123456789");
      Expect (Dis_Crc.Crc32 (Check, 0, -1) = 0, "CRC-32 of nothing");
      Report_Test ("crc", Before);
   end Test_Crc;

   --  The conflict test -----------------------------------------------------------------------

   function Pair_At (X0, Y0 : I64; Vx, Vy : I64 := 0; Z : I64 := 0; Z_Known : Boolean := True)
                     return Pair_In
   is (X0 => X0, Y0 => Y0, Vx => Vx, Vy => Vy, W0 => 0, Wv => 0, Z_Known => Z_Known,
       Z0 => 60 * Z, Vz => 0, ZW0 => 0, Zwv => 0);

   -- REQ: OA-DIS-026
   procedure Test_Minima_Are_Strict is
      Before : constant Natural := Failures;
      M      : constant Minima := (H => 9_260_000, V => 1_000_000);
   begin
      --  horizontal: exactly the minimum is not a loss, a millimetre less is
      Expect (not Test_Pair (Pair_At (9_260_000, 0), M).In_Conflict, "exactly 5 NM is clear");
      Expect (Test_Pair (Pair_At (9_259_999, 0), M).In_Conflict, "5 NM less 1 mm is a conflict");
      Expect (not Test_Pair (Pair_At (6_548_000, 6_548_000), M).In_Conflict,
              "diagonal 9.26 km (6.548 km each) is clear, being 9.2601 km");
      Expect (Test_Pair (Pair_At (6_547_000, 6_547_000), M).In_Conflict, "diagonal under is a loss");
      --  vertical: exactly 1,000 ft is clear, 1 mft less is a conflict
      Expect (not Test_Pair (Pair_At (0, 0, Z => 1_000_000), M).In_Conflict, "1,000 ft apart is clear");
      Expect (Test_Pair (Pair_At (0, 0, Z => 999_999), M).In_Conflict, "999.999 ft apart is a loss");
      Expect (Test_Pair (Pair_At (0, 0, Z => -999_999), M).In_Conflict, "below is the same");
      --  a missing altitude: horizontal only
      Expect (Test_Pair (Pair_At (0, 0, Z => 5_000_000, Z_Known => False), M).In_Conflict,
              "an altitude missing leaves the horizontal test");
      --  the run's own minima
      declare
         Dev : constant Minima := (H => 1_300_000, V => 300_000);
      begin
         Expect (not Test_Pair (Pair_At (1_300_000, 0), Dev).In_Conflict, "1,300 m exactly is clear");
         Expect (Test_Pair (Pair_At (1_299_999, 0, Z => 299_999), Dev).In_Conflict, "inside both");
         Expect (not Test_Pair (Pair_At (1_299_999, 0, Z => 300_000), Dev).In_Conflict,
                 "300 ft exactly is clear");
      end;
      Expect (Minima_Ok (926, 200) and then Minima_Ok (100_000, 100_000), "the range is inclusive");
      Expect (not Minima_Ok (925, 1_000) and then not Minima_Ok (9_260, 199)
              and then not Minima_Ok (100_001, 1_000) and then not Minima_Ok (9_260, 100_001),
              "outside the range is refused");
      Report_Test ("minima are strict", Before);
   end Test_Minima_Are_Strict;

   --  At 40,850 ft climbing 100 ft a minute, the altitude 120 s on is 41,050 ft and its interval
   --  there 250 ft: 41,300 ft exactly, which reaches it (DIS-30a). A thousandth of a foot lower
   --  does not. The Rust thread's test has the same numbers.
   --  REQ: OA-DIS-008
   procedure Test_Upper_Edge is
      Before : constant Natural := Failures;
   begin
      Expect (Reaches_Upper (60 * 40_850_000, 100, 3_000_000, 100), "41,300 ft exactly reaches");
      Expect (not Reaches_Upper (60 * 40_849_999, 100, 3_000_000, 100), "under it does not");
      Expect (Pair_Minima ((others => <>), True).V = 2_000_000, "1,000 ft is 2,000 there");
      Expect (Pair_Minima ((others => <>), False).V = 1_000_000, "and 1,000 below");
      Expect (Pair_Minima ((H => 9_260_000, V => 300_000), True).V = 600_000, "300 ft is 600");
      Expect (Pair_Minima ((H => 9_260_000, V => V_Min_T'Last), True).V = V_Min_T'Last, "the cap");
      Report_Test ("the edge of FL 410", Before);
   end Test_Upper_Edge;

   -- REQ: OA-DIS-026
   procedure Test_Segments_And_Intervals is
      Before : constant Natural := Failures;
      M      : constant Minima := (H => 9_260_000, V => 1_000_000);
      --  head-on at 231.5 m/s each: 462 m/s closing, 50 km apart: loss starts at (50 - 9.26) km
      P      : constant Pair_In := Pair_At (50_000_000, 0, Vx => -463_000);
      R      : constant Pair_Result := Test_Pair (P, M);
   begin
      Expect (R.In_Conflict, "head-on pair is in conflict inside the horizon");
      --  50,000 m - 463 m/s * t < 9,260 m at t > 87.99 s: the segment [86, 88] ends at 88
      Expect (R.First_Seg = 43, "first conflicting segment is [86 s, 88 s]");
      Expect (not Test_Pair (Pair_At (70_000_000, 0, Vx => -463_000), M).In_Conflict,
              "70 km apart closes only to 14.5 km in 120 s: clear");
      Expect (Horizon_Possible (P, M), "the horizon box does not clear a pair in conflict");
      --  a position interval widens the box: two 5 km half-widths close the gap by 10 km
      declare
         W : Pair_In := Pair_At (60_000_000, 0);
      begin
         Expect (not Test_Pair (W, M).In_Conflict, "60 km apart and still is clear");
         W.W0 := 51_000_000;
         Expect (Test_Pair (W, M).In_Conflict, "a 51 km interval makes it a conflict");
      end;
      --  a velocity interval grows with the time to the segment's end
      declare
         W : Pair_In := Pair_At (60_000_000, 0);
      begin
         W.Wv := 500_000;   --  500 m/s: 60 km in 120 s (ceil): conflict from the segment ending at 102 s
         Expect (Test_Pair (W, M).In_Conflict, "a velocity interval reaches over the horizon");
         Expect (Test_Pair (W, M).First_Seg = 50, "at the segment ending at 102 s (51 s)");
      end;
      --  altitude: relative rate 4,000 ft/min closes 15,000 ft in 225 s: levels in the horizon
      declare
         W : Pair_In := Pair_At (0, 0, Z => 5_000_000);
      begin
         W.Vz := -3_000;   --  ft/min
         Expect (Test_Pair (W, M).In_Conflict, "5,000 ft apart at 3,000 ft/min closing is a loss");
         Expect (Test_Pair (W, M).First_Seg = 40, "vertical minimum is crossed in the segment [80 s, 82 s]");
      end;
      Report_Test ("segments and intervals", Before);
   end Test_Segments_And_Intervals;

   --  The horizon box clears no pair that a segment would call a conflict. Pseudo-random pairs.
   -- REQ: OA-DIS-026
   procedure Test_Horizon_Box_Is_Sound is
      Before : constant Natural := Failures;
      Seed   : I64 := 12_345;
      Skipped, Alerted : Natural := 0;
      M      : constant Minima := (H => 9_260_000, V => 1_000_000);

      function Next (Lo, Hi : I64) return I64 is
      begin
         --  Park and Miller's generator: Seed stays below 2**31 - 1
         Seed := (Seed * 48_271) mod 2_147_483_647;
         return Lo + Seed mod (Hi - Lo + 1);
      end Next;
   begin
      for I in 1 .. 20_000 loop
         declare
            P : constant Pair_In :=
              (X0 => Next (-80_000_000, 80_000_000), Y0 => Next (-80_000_000, 80_000_000),
               Vx => Next (-900_000, 900_000), Vy => Next (-900_000, 900_000),
               W0 => Next (0, 3_000_000), Wv => Next (0, 400_000),
               Z_Known => Next (0, 3) /= 0,
               Z0 => 60 * Next (-3_000_000, 3_000_000), Vz => Next (-6_000, 6_000),
               ZW0 => Next (0, 60 * 200_000), Zwv => Next (0, 1_000));
            Hit : constant Boolean := Test_Pair (P, M).In_Conflict;
         begin
            if Hit then
               Alerted := Alerted + 1;
               Expect (Horizon_Possible (P, M), "the horizon box cleared a pair in conflict");
            elsif not Horizon_Possible (P, M) then
               Skipped := Skipped + 1;
            end if;
         end;
      end loop;
      Expect (Alerted > 500 and then Skipped > 500, "the random pairs cover both outcomes");
      Report_Test ("horizon box is sound", Before);
   end Test_Horizon_Box_Is_Sound;

   --  The timing rules ------------------------------------------------------------------------

   -- REQ: OA-DIS-027
   procedure Test_Shown_And_Held is
      Before : constant Natural := Failures;
   begin
      Expect (Is_Shown (10_000, 10_000) and then Is_Now (10_000, 10_000), "in conflict now is shown");
      Expect (Is_Shown (10_000, 12_999) and then not Is_Now (10_000, 12_999),
              "2.999 s after is shown, not now");
      Expect (not Is_Shown (10_000, 13_000), "3 s after is not shown (the 3 s is exclusive)");
      Expect (not Is_Shown (10_000, 9_000), "a last cycle in the future is not shown");
      Expect (not Is_Expired (10_000, 130_000), "120 s after is still held");
      Expect (Is_Expired (10_000, 130_001), "more than 120 s after is closed");
      Expect (Hold_Ms = 120_000 and then Show_Ms = 3_000, "the figures of DIS-34");
      Report_Test ("shown and held", Before);
   end Test_Shown_And_Held;

   -- REQ: OA-DIS-028
   procedure Test_Code_1200 is
      Before : constant Natural := Failures;
   begin
      Expect (Code_Counts (True, 100_000, 100_000), "a code counts at the report's own time");
      Expect (Code_Counts (True, 100_000, 136_000), "a code counts for 36 s, the edge inclusive");
      Expect (not Code_Counts (True, 100_000, 136_001), "and not after");
      Expect (not Code_Counts (False, 100_000, 100_000), "no code is no code");
      Expect (not Code_Counts (True, 100_000, 99_999), "a code from the future does not count");
      Expect (Raises_No_Alert (True, True, 1200, 1200), "two aircraft on 1200 raise no alert");
      Expect (not Raises_No_Alert (True, True, 1200, 4000), "1200 and another code alert");
      Expect (not Raises_No_Alert (True, False, 1200, 1200), "1200 and no code alert");
      Expect (not Raises_No_Alert (False, False, 1200, 1200), "codes that aged out alert");
      Report_Test ("code 1200", Before);
   end Test_Code_1200;

   --  The tracker -----------------------------------------------------------------------------

   -- REQ: OA-DIS-024
   procedure Test_Track_Life is
      use Dis_Tracker;
      Before : constant Natural := Failures;
   begin
      Reset;
      Process (Rep (1, 1_000, 300_000_000, -820_000_000));
      Expect (Count = 1 and then Table (1).Status = Tentative, "a first report makes a tentative track");
      Process (Rep (1, 2_000, 300_000_000, -820_000_000 + 0));
      Expect (Table (1).Status = Confirmed and then Cnt.Confirmations = 1,
              "a second report within 60 s confirms it");
      Expect (Cnt.Accepted = 2, "both were accepted");
      Process (Rep (1, 2_000, 300_000_000, -820_000_000));
      Expect (Cnt.Refused_Duplicate_Time = 1, "a repeated time is refused");
      Process (Rep (1, 1_500, 300_000_000, -820_000_000));
      Expect (Cnt.Refused_Out_Of_Order = 1, "an older time is refused");
      declare
         G : Report := Rep (2, 3_000, 300_000_000, -820_000_000);
      begin
         G.Ground := True;
         Process (G);
         Expect (Count = 1 and then Cnt.Ground_No_Track = 1, "a report on the ground makes no track");
      end;
      --  coasting and dropping: 5 s coasts, 60 s drops
      Expect (not Coasting (Table (1), 6_999) and then Coasting (Table (1), 7_000), "coast at 5 s");
      Expire (61_999);
      Expect (Count = 1, "held at 59.999 s");
      Expire (62_000);
      Expect (Count = 0 and then Cnt.Dropped = 1, "dropped at 60 s");
      --  a tentative track whose second report is late starts again
      Process (Rep (3, 100_000, 300_000_000, -820_000_000));
      Process (Rep (3, 161_000, 300_000_000, -820_000_000));
      Expect (Table (1).Status = Tentative and then Cnt.Tentative_Restarts = 1,
              "a second report after 60 s does not confirm");
      Report_Test ("track life", Before);
   end Test_Track_Life;

   -- REQ: OA-DIS-024
   procedure Test_Gate_And_Challenger is
      use Dis_Tracker;
      Before : constant Natural := Failures;
   begin
      Reset;
      --  an aircraft flying east at 450 kt (231.5 m/s)
      Process (Rep (1, 0, 300_000_000, -820_000_000));
      Process (Rep (1, 1_000, 300_000_000, -819_975_900));
      Expect (Table (1).Status = Confirmed, "confirmed");
      --  the next report 100 km north: outside the gate, held as the challenger
      Process (Rep (1, 2_000, 309_000_000, -819_951_800));
      Expect (Cnt.Gate_Rejects = 1 and then Table (1).Ch_Valid, "a far report is the challenger");
      Expect (Table (1).Lat = 300_000_000, "and the track is not changed");
      --  a report that fits the track clears the challenger
      Process (Rep (1, 3_000, 300_000_000, -819_927_700));
      Expect (not Table (1).Ch_Valid, "a report that fits the track clears the challenger");
      --  two reports that fit each other replace the track
      Process (Rep (1, 4_000, 309_000_000, -819_903_600));
      Process (Rep (1, 5_000, 309_000_000, -819_879_500));
      Expect (Cnt.Reinits = 1 and then Table (1).Lat = 309_000_000, "a second report that fits the "
              & "challenger replaces the track");
      Report_Test ("gate and challenger", Before);
   end Test_Gate_And_Challenger;

   -- REQ: OA-DIS-024
   procedure Test_Table_Capacity is
      use Dis_Tracker;
      Before : constant Natural := Failures;
   begin
      Reset;
      for N in 1 .. Max_Tracks + 3 loop
         Process (Rep (N, 1_000, 300_000_000, -820_000_000));
      end loop;
      Expect (Count = Max_Tracks and then Cnt.Refused_Capacity = 3, "the 8,193rd track is refused");
      for I in 2 .. Count loop
         Expect (Table (I - 1).Addr < Table (I).Addr, "the table is in address order");
         exit when Failures > Before;
      end loop;
      Reset;
      Report_Test ("table capacity", Before);
   end Test_Table_Capacity;

   --  The alert -------------------------------------------------------------------------------

   --  Two aircraft head-on at 450 kt, 5 NM apart at once: both confirmed, then one cycle at a
   --  time at 1 s
   procedure Two_Head_On (Code_A, Code_B : Natural := 0) is
      use Dis_Tracker;
      A : Report := Rep (1, 0, 300_000_000, -820_000_000, Trk => 900);
      B : Report := Rep (2, 0, 300_000_000, -819_000_000, Trk => 2700);
   begin
      Reset;
      A.Code_Known := Code_A /= 0;
      A.Code := Code_A;
      B.Code_Known := Code_B /= 0;
      B.Code := Code_B;
      Process (A);
      Process (B);
      A.Time := 1_000;
      B.Time := 1_000;
      A.Lon := A.Lon + 24;
      B.Lon := B.Lon - 24;
      Process (A);
      Process (B);
   end Two_Head_On;

   -- REQ: OA-DIS-027
   procedure Test_Alert_Opens_Holds_And_Closes is
      use Dis_Alert;
      Before : constant Natural := Failures;
      M      : constant Minima := (H => 9_260_000, V => 1_000_000);
   begin
      Two_Head_On;
      Run (2_000, M);
      Expect (Alert_Count = 1 and then Last_Stats.Open = 1, "the pair opens an alert at once");
      Expect (Alerts (1).First = 2_000 and then Alerts (1).Last = 2_000, "first and last cycle");
      Expect (Cnt.Pairs_Opened = 1, "one alert opened");
      --  take the tracks away from conflict: remove them, run cycles
      Dis_Tracker.Clear;
      Run (3_000, M);
      Expect (Last_Stats.Open = 1 and then Last_Stats.Held = 0, "shown 1 s after the last cycle");
      Run (4_999, M);
      Expect (Last_Stats.Open = 1, "shown 2.999 s after");
      Run (5_000, M);
      Expect (Last_Stats.Open = 0 and then Last_Stats.Held = 1, "not shown at 3 s, held");
      Run (122_000, M);
      Expect (Alert_Count = 1 and then Last_Stats.Held = 1, "held at 120 s");
      Run (122_001, M);
      Expect (Alert_Count = 0 and then Cnt.Pairs_Closed = 1, "closed after 120 s");
      Report_Test ("alert opens, holds and closes", Before);
   end Test_Alert_Opens_Holds_And_Closes;

   -- REQ: OA-DIS-028
   procedure Test_Alert_Skips_Two_On_1200 is
      use Dis_Alert;
      Before : constant Natural := Failures;
      M      : constant Minima := (H => 9_260_000, V => 1_000_000);
   begin
      Two_Head_On (1200, 1200);
      Run (2_000, M);
      Expect (Alert_Count = 0 and then Last_Stats.In_Conflict = 1 and then Last_Stats.Vfr = 1,
              "two on 1200: tested, counted, no alert");
      Two_Head_On (1200, 4000);
      Run (2_000, M);
      Expect (Alert_Count = 1 and then Last_Stats.Vfr = 0, "1200 and another code alerts");
      Two_Head_On (1200, 0);
      Run (2_000, M);
      Expect (Alert_Count = 1, "1200 and none alerts");
      --  the code is kept for 36 s and then forgotten: both on 1200 at the report, the cycle
      --  37 s later has neither (and the pair is not in conflict any more as the tracks coast...)
      Two_Head_On (1200, 1200);
      Run (37_001, M);
      Expect (Last_Stats.Vfr = 0, "after 36 s the codes no longer count");
      Report_Test ("two on 1200", Before);
   end Test_Alert_Skips_Two_On_1200;

   -- REQ: OA-DIS-028
   procedure Test_1200_Alert_Is_Not_Extended is
      use Dis_Alert;
      Before : constant Natural := Failures;
      M      : constant Minima := (H => 9_260_000, V => 1_000_000);
   begin
      Two_Head_On (1200, 4000);
      Run (2_000, M);
      Expect (Alert_Count = 1, "one on 1200 alerts");
      --  the second aircraft takes code 1200: the pair is no longer extended
      declare
         use Dis_Tracker;
         B : Report := Rep (2, 2_000, 300_000_000, -819_000_000 - 48, Trk => 2700);
      begin
         B.Code_Known := True;
         B.Code := 1200;
         Process (B);
         Process (Rep (1, 2_000, 300_000_000, -820_000_000 + 48, Trk => 900));
      end;
      Run (3_000, M);
      Expect (Alerts (1).Last = 2_000 and then Last_Stats.Vfr = 1,
              "a held alert of a pair now on 1200 is not extended");
      Run (5_000, M);
      Expect (Last_Stats.Open = 0, "and is not shown 3 s after its last cycle in conflict");
      Report_Test ("1200 alert is not extended", Before);
   end Test_1200_Alert_Is_Not_Extended;

   -- REQ: OA-DIS-024
   procedure Test_Alert_Order_And_Cells is
      use Dis_Alert;
      use Dis_Tracker;
      Before : constant Natural := Failures;
      M      : constant Minima := (H => 9_260_000, V => 1_000_000);
   begin
      --  three aircraft in a row, 6 km apart on the same course, closing on one another
      Reset;
      for K in 1 .. 2 loop
         for N in 1 .. 3 loop
            declare
               R : Report := Rep (N, I64 (K) * 1_000, 300_000_000,
                                  -820_000_000 + I64 (N) * 600 + I64 (K) * 5 * (if N = 2 then -1 else 1),
                                  Trk => (if N = 2 then 2700 else 900));
            begin
               Process (R);
            end;
         end loop;
      end loop;
      Run (2_000, M);
      Expect (Alert_Count >= 2, "pairs among three");
      for I in 2 .. Alert_Count loop
         Expect (Alerts (I - 1).A < Alerts (I).A
                 or else (Alerts (I - 1).A = Alerts (I).A and then Alerts (I - 1).B < Alerts (I).B),
                 "alerts are in order of pair");
      end loop;
      --  across a 1.5 degree cell edge: lat 29.9999 and 30.0001 lie in neighbouring cells
      Reset;
      Process (Rep (1, 1_000, 299_999_000, -820_000_000, Trk => 0, Gs => 0));
      Process (Rep (2, 1_000, 300_001_000, -820_000_000, Trk => 0, Gs => 0));
      Process (Rep (1, 2_000, 299_999_000, -820_000_000, Trk => 0, Gs => 0));
      Process (Rep (2, 2_000, 300_001_000, -820_000_000, Trk => 0, Gs => 0));
      Run (2_000, M);
      Expect (Alert_Count = 1, "a pair across a cell edge is found");
      Report_Test ("alert order and cell edge", Before);
   end Test_Alert_Order_And_Cells;

   --  The reader ------------------------------------------------------------------------------

   --  Puts a frame of kind K with the payload in the buffer after Fill.
   procedure Add_Frame (K : Byte; Payload : Byte_Array; Break_Crc : Boolean := False) is
      use Dis_Frames;
      At0 : constant Natural := Fill;
      Len : constant Natural := Payload'Length;
   begin
      Buf (At0 .. At0 + 3) := (16#4F#, 16#41#, 16#46#, 16#31#);
      Buf (At0 + 4) := K;
      Buf (At0 + 5 .. At0 + 31) := (others => 0);
      Buf (At0 + 32) := Byte (Len mod 256);
      Buf (At0 + 33) := Byte ((Len / 256) mod 256);
      Buf (At0 + 34) := Byte ((Len / 65_536) mod 256);
      Buf (At0 + 35) := 0;
      Buf (At0 + 36 .. At0 + 35 + Len) := Payload;
      declare
         C : U32 := Dis_Crc.Crc32 (Buf, At0, At0 + 35 + Len);
      begin
         if Break_Crc then
            C := C xor 1;
         end if;
         for J in 0 .. 3 loop
            Buf (At0 + 36 + Len + J) := Byte ((C / U32 (256 ** J)) mod 256);
         end loop;
      end;
      Fill := At0 + 36 + Len + 4;
   end Add_Frame;

   --  An ADS3 payload of the reports given (the fields the thread reads).
   function Ads_Payload (Count : Natural; Magic : Character := '3'; Rec : Natural := 80)
                         return Byte_Array
   is
      P : Byte_Array (0 .. 15 + Rec * Count) := (others => 0);
   begin
      P (0 .. 3) := (16#41#, 16#44#, 16#53#, Byte (Character'Pos (Magic)));
      P (4) := Byte (Rec);
      P (8) := Byte (Count);
      return P;
   end Ads_Payload;

   procedure Set_U32 (P : in out Byte_Array; At_Pos : Natural; V : I64) is
      X : I64 := (if V < 0 then V + 2**32 else V);
   begin
      for J in 0 .. 3 loop
         P (At_Pos + J) := Byte (X mod 256);
         X := X / 256;
      end loop;
   end Set_U32;

   -- REQ: OA-DIS-030
   procedure Test_Reader_Resynchronises is
      use Dis_Frames;
      Before : constant Natural := Failures;
      Status : Frame_Status;
      Kind, First, Len : Natural;
      Good   : constant Byte_Array (0 .. 9) := (others => 7);
   begin
      Reset;
      Start := 0;
      Fill := 0;
      --  junk, a frame with a broken CRC, junk, a good frame, a frame of kind 9, a good one
      Buf (0 .. 6) := (1, 2, 3, 4, 5, 6, 7);
      Fill := 7;
      Add_Frame (1, Good, Break_Crc => True);
      Add_Frame (1, Good);
      Add_Frame (9, Good);
      Add_Frame (3, Good);
      Next_Frame (Status, Kind, First, Len);
      Expect (Status = Frame_Ready and then Kind = 1 and then Len = 10, "the good frame is found");
      Expect (Cnt.Bytes_Discarded >= 7 + 50, "the junk and the broken frame are counted discarded");
      Accept_Frame;
      Next_Frame (Status, Kind, First, Len);
      Expect (Status = Frame_Ready and then Kind = 3, "the frame of an unknown kind is skipped");
      Accept_Frame;
      Next_Frame (Status, Kind, First, Len);
      Expect (Status = Need_Data, "then the reader wants more");
      Expect (Cnt.Frames = 2, "two frames were read");
      --  a frame cut short waits; the bytes of a frame that never ends are discarded at the end
      Add_Frame (1, Good);
      Fill := Fill - 5;
      Next_Frame (Status, Kind, First, Len);
      Expect (Status = Need_Data, "a frame cut short waits");
      Finish;
      Expect (Start = Fill, "the end of input leaves nothing unread");
      Report_Test ("reader resynchronises", Before);
   end Test_Reader_Resynchronises;

   -- REQ: OA-DIS-030
   procedure Test_Payload_Classes is
      use Dis_Ads;
      Before  : constant Natural := Failures;
      Class   : Payload_Class;
      Version : Version_T;
      Rl, Cn  : Natural;
      P3      : Byte_Array := Ads_Payload (2);
      P1      : constant Byte_Array := Ads_Payload (2, '1', 64);
   begin
      Classify (P3, 0, P3'Length, Class, Version, Rl, Cn);
      Expect (Class = Good and then Version = 3 and then Rl = 80 and then Cn = 2, "an ADS3 payload");
      Classify (P1, 0, P1'Length, Class, Version, Rl, Cn);
      Expect (Class = Good and then Version = 1 and then Rl = 64, "an ADS1 payload");
      declare
         Q : constant Byte_Array := (16#58#, 0, 0, 0);
      begin
         Classify (Q, 0, 4, Class, Version, Rl, Cn);
         Expect (Class = Not_Ads, "another payload is not ADS");
      end;
      Classify (P3, 0, P3'Length - 1, Class, Version, Rl, Cn);
      Expect (Class = Bad_Length, "a length other than its header's is not a frame");
      P3 (6) := 1;
      Classify (P3, 0, P3'Length, Class, Version, Rl, Cn);
      Expect (Class = Refused, "a nonzero reserved field is refused whole");
      P3 := Ads_Payload (2);
      P3 (4) := 64;
      Classify (P3, 0, P3'Length, Class, Version, Rl, Cn);
      Expect (Class = Bad_Length, "an ADS3 payload with 64-byte records is not read");
      Report_Test ("payload classes", Before);
   end Test_Payload_Classes;

   -- REQ: OA-DIS-030
   procedure Test_Record_Reading is
      use Dis_Ads;
      Before : constant Natural := Failures;
      P      : Byte_Array := Ads_Payload (3);
      R      : Report;
      Ok     : Boolean;
   begin
      --  record 0: an ordinary report; record 1: latitude out of range; record 2: flag bit 5
      for N in 0 .. 2 loop
         declare
            At0 : constant Natural := 16 + 80 * N;
         begin
            Set_U32 (P, At0, 16#A0_0001#);
            Set_U32 (P, At0 + 4, 300_000_000);
            Set_U32 (P, At0 + 8, -820_000_000);
            Set_U32 (P, At0 + 12, 35_000);
            Set_U32 (P, At0 + 20, -2**31);
            P (At0 + 24 .. At0 + 31) := (16#C0#, 16#74#, 16#4D#, 16#0A#, 16#7E#, 16#EC#, 16#EF#, 16#18#);
            Set_U32 (P, At0 + 32, 4_500 + 900 * 65_536);
            Set_U32 (P, At0 + 36, 1200);
            P (At0 + 49) := 9;
            P (At0 + 50) := 10;
            P (At0 + 51) := 4;
         end;
      end loop;
      Set_U32 (P, 16 + 80 + 4, 950_000_000);
      P (16 + 160 + 38) := 32;
      Read_Record (P, 0, 80, 0, 3, R, Ok);
      Expect (Ok and then R.Addr = 16#A0_0001# and then R.Lat = 300_000_000
              and then R.Lon = -820_000_000, "position and address");
      Expect (R.Alt_Known and then R.Alt_Ft = 35_000, "altitude");
      Expect (not R.Vr_Known, "an absent rate is absent");
      Expect (R.Vel_Known and then R.Gs = 4_500 and then R.Trk = 900, "ground speed and track");
      Expect (R.Code_Known and then R.Code = 1200, "the code is read as it is given");
      Expect (R.Nacp = 10 and then R.Nic = 9 and then R.Nacv = 4, "quality values");
      Expect (R.Time = 1_796_914_802_427, "time in ms from the 64-bit ns field");
      Read_Record (P, 0, 80, 1, 3, R, Ok);
      Expect (not Ok, "a latitude off the globe drops the record");
      Read_Record (P, 0, 80, 2, 3, R, Ok);
      Expect (not Ok, "flags in bits 5 to 7 drop the record");
      Report_Test ("record reading", Before);
   end Test_Record_Reading;

   --  The engine ------------------------------------------------------------------------------

   -- REQ: OA-DIS-024
   procedure Test_Clock_And_Cycles is
      use Dis_Engine;
      Before : constant Natural := Failures;
      V      : Verdict;
      W      : constant Wall_Info := (others => 0);
   begin
      Reset;
      Init ((H => 9_260_000, V => 1_000_000));
      Expect (Dis_Out.Len > 0, "the header lines are written");
      Pre_Check (Rep (1, 1_427, 300_000_000, -820_000_000), V);
      Expect (V = Proceed and then Next_Cycle = 2_000, "the first cycle is the second after the first report");
      Expect (not Cycle_Due (2_000) and then Cycle_Due (2_001),
              "a cycle is due before a report after it, not one at it");
      Emit_Cycle (W);
      Expect (Last_Cycle = 2_000 and then Next_Cycle = 3_000, "a cycle was written");
      Pre_Check (Rep (1, 400_000, 300_000_000, -820_000_000), V);
      Expect (V = Refused and then Cnt.Refused_Clock_Ahead = 1, "a report 398 s ahead is a clock fault");
      Pre_Check (Rep (1, 2_000, 300_000_000, -820_000_000, Alt_Ft => 1), V);
      Expect (V = Proceed, "a report in the window is read");
      declare
         Bad : Report := Rep (1, 3_000, 300_000_000, -820_000_000);
      begin
         Bad.Non_Icao := True;
         Pre_Check (Bad, V);
         Expect (V = Refused and then Cnt.Refused_Non_Icao = 1, "a non-ICAO address is refused");
         Bad := Rep (1, 3_000, 300_000_000, -820_000_000);
         Bad.Source := 5;
         Pre_Check (Bad, V);
         Expect (V = Refused and then Cnt.Refused_Source = 1, "a multilateration source is refused");
         Bad.Source := 255;
         Bad.Stale := True;
         Pre_Check (Bad, V);
         Expect (V = Refused and then Cnt.Refused_Stale = 1, "a stale report is refused");
      end;
      --  49 faults on one side do not move the clock, the 50th does
      for K in 1 .. 49 loop
         Pre_Check (Rep (1, 90_000_000 + I64 (K) * 10, 300_000_000, -820_000_000), V);
         Expect (V = Refused, "a fault is refused");
      end loop;
      Expect (Cnt.Clock_Rebases = 0, "49 do not move the clock");
      Pre_Check (Rep (1, 90_000_500, 300_000_000, -820_000_000), V);
      Expect (V = Proceed and then Cnt.Clock_Rebases = 1 and then Clock = 90_000_500,
              "the 50th moves it");
      Report_Test ("clock and cycles", Before);
   end Test_Clock_And_Cycles;

   -- REQ: OA-DIS-024
   procedure Test_Block_Format is
      use Dis_Engine;
      use Ada.Strings.Fixed;
      Before : constant Natural := Failures;
      V      : Verdict;
   begin
      Reset;
      Init ((H => 1_300_000, V => 300_000));
      declare
         Head : String (1 .. Dis_Out.Len);
      begin
         for I in Head'Range loop
            Head (I) := Character'Val (Dis_Out.Buf (I - 1));
         end loop;
         Expect (Head = "DIS2 dis-thread 0.1.0-spark" & Character'Val (10)
                        & "C 1300000 300000 120000" & Character'Val (10),
                 "the first two lines of the stream");
      end;
      for T in 1 .. 2 loop
         Pre_Check (Rep (1, I64 (T) * 1_000, 300_000_000, -820_000_000), V);
         Dis_Tracker.Process (Rep (1, I64 (T) * 1_000, 300_000_000, -820_000_000));
      end loop;
      Emit_Cycle ((Wall_Ms => 5, Input_Age_Ms => 6, Cycle_Us => 7));
      declare
         Text : String (1 .. Dis_Out.Len);
      begin
         for I in Text'Range loop
            Text (I) := Character'Val (Dis_Out.Buf (I - 1));
         end loop;
         Expect (Text (1 .. 8) = "B 1000" & Character'Val (10) & "T",
                 "the block begins with B and its time, then the tracks");
         Expect (Index (Text, "T a00001 300000000 -820000000 ") > 0, "a track line");
         Expect (Index (Text, "H wall_ms=5 input_age_ms=6 cycle_us=7 status=ok confirmed=1 tentative=0")
                 > 0, "the health line");
         Expect (Index (Text, "pairs_open=0 pairs_held=0 pairs_opened=0 pairs_closed=0") > 0,
                 "the alert counts");
         Expect (Index (Text, "E 1000 1 0" & Character'Val (10)) = Text'Last - 10, "the end line counts");
      end;
      Write_End ("end_of_input");
      declare
         Last : String (1 .. Dis_Out.Len);
      begin
         for I in Last'Range loop
            Last (I) := Character'Val (Dis_Out.Buf (I - 1));
         end loop;
         Expect (Last (1 .. 2) = "Z " and then Index (Last, " end_of_input" & Character'Val (10)) > 2
                 and then Last (Last'Last) = Character'Val (10), "the closing line");
      end;
      Report_Test ("block format", Before);
   end Test_Block_Format;

begin
   Test_Trig_Table;
   Test_Degree_Lengths;
   Test_Crc;
   Test_Minima_Are_Strict;
   Test_Segments_And_Intervals;
   Test_Horizon_Box_Is_Sound;
   Test_Shown_And_Held;
   Test_Code_1200;
   Test_Track_Life;
   Test_Gate_And_Challenger;
   Test_Table_Capacity;
   Test_Alert_Opens_Holds_And_Closes;
   Test_Alert_Skips_Two_On_1200;
   Test_1200_Alert_Is_Not_Extended;
   Test_Alert_Order_And_Cells;
   Test_Reader_Resynchronises;
   Test_Payload_Classes;
   Test_Record_Reading;
   Test_Clock_And_Cycles;
   Test_Block_Format;
   Ada.Text_IO.Put_Line (Natural'Image (Runs) & " tests," & Natural'Image (Failures) & " failures");
   if Failures > 0 then
      Ada.Command_Line.Set_Exit_Status (1);
   end if;
end Dis_Tests;
