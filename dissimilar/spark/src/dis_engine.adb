with Dis_Out;     use Dis_Out;
with Dis_Tracker; use Dis_Tracker;
with Dis_Alert;
with Dis_Rules;   use Dis_Rules;

package body Dis_Engine
  with SPARK_Mode
is

   --  DIS-4 faults: which side the run is on, how long it is, the time of its last report.
   Fault_Side : Natural range 0 .. 2 := 0;
   Fault_Run  : Natural range 0 .. Fault_Moves := 0;
   Fault_Last : Time_Ms := 0;

   Reserve : constant := 4_096;   --  room kept for the H and E lines of a block

   function Ceil_Second (T : Time_Ms) return Time_Ms
   is (Clamp (T - (T mod 1_000) + (if T mod 1_000 = 0 then 0 else 1_000),
              -(2**44), Last_Time));

   procedure Init (M : Minima) is
   begin
      Run_Minima := M;
      Clock_Set := False;
      Clock := 0;
      Next_Cycle := 0;
      Last_Cycle := 0;
      Cycles := 0;
      Fault_Side := 0;
      Fault_Run := 0;
      Dis_Out.Reset;
      Put ("DIS2 dis-thread 0.1.0-spark");
      Put_Char (Character'Val (10));
      Put ("C ");
      Put_Int (M.H);
      Put_Char (' ');
      Put_Int (M.V);
      Put_Char (' ');
      Put_Int (Horizon_Ms);
      Put_Char (Character'Val (10));
   end Init;

   procedure Rebase (T : Time_Ms) is
   begin
      for I in 1 .. Dis_Tracker.Count loop
         Cnt.Dropped := Bump (Cnt.Dropped);
      end loop;
      Dis_Tracker.Clear;
      Dis_Alert.Clear;
      Clock := T;
      Next_Cycle := Ceil_Second (T);
      Fault_Side := 0;
      Fault_Run := 0;
      Cnt.Clock_Rebases := Bump (Cnt.Clock_Rebases);
   end Rebase;

   procedure Pre_Check (R : Report; V : out Verdict) is
      Diff : I64;
      Side : Natural range 1 .. 2;
   begin
      V := Refused;
      Cnt.Reports_In := Bump (Cnt.Reports_In);
      if R.Non_Icao then
         Cnt.Refused_Non_Icao := Bump (Cnt.Refused_Non_Icao);
         return;
      elsif not Source_Ok (R.Source) then
         Cnt.Refused_Source := Bump (Cnt.Refused_Source);
         return;
      elsif R.Stale then
         Cnt.Refused_Stale := Bump (Cnt.Refused_Stale);
         return;
      end if;
      if not Clock_Set then
         Clock_Set := True;
         Clock := R.Time;
         Next_Cycle := Ceil_Second (R.Time);
         V := Proceed;
         return;
      end if;
      Diff := R.Time - Clock;
      if Diff > Clock_Window_Ms or else Diff < -Clock_Window_Ms then
         if Diff > 0 then
            Side := 1;
            Cnt.Refused_Clock_Ahead := Bump (Cnt.Refused_Clock_Ahead);
         else
            Side := 2;
            Cnt.Refused_Clock_Behind := Bump (Cnt.Refused_Clock_Behind);
         end if;
         --  A run of faults on one side, each within 300 s of the one before.
         if Fault_Side = Side and then Fault_Run >= 1
           and then abs (R.Time - Fault_Last) <= Clock_Window_Ms
         then
            Fault_Run := Natural'Min (Fault_Run + 1, Fault_Moves);
         else
            Fault_Side := Side;
            Fault_Run := 1;
         end if;
         Fault_Last := R.Time;
         if Fault_Run = Fault_Moves then
            Rebase (R.Time);
            V := Proceed;
         end if;
         return;
      end if;
      Fault_Side := 0;
      Fault_Run := 0;
      if R.Time > Clock then
         Clock := R.Time;
      end if;
      V := Proceed;
   end Pre_Check;

   procedure Put_Nl is
   begin
      Put_Char (Character'Val (10));
   end Put_Nl;

   --  Round to the nearest foot, halves away from zero.
   function Round_Ft (Mft_Value : I64) return I64
   is (if Mft_Value >= 0 then (Mft_Value + 500) / 1000 else -((-Mft_Value + 500) / 1000))
   with Pre => Mft_Value in -(2**42) .. 2**42;

   procedure Emit_Cycle (W : Wall_Info) is
      T      : constant Time_Ms := Next_Cycle;
      Tracks_Written, Pairs_Written : Natural := 0;
      Confirmed_N, Tentative_N, Coasting_N, Ground_N : Natural := 0;
      Truncated : Boolean := False;
   begin
      Dis_Out.Reset;
      Put ("B ");
      Put_Int (T);
      Put_Nl;
      Dis_Tracker.Expire (T);
      Dis_Alert.Run (T, Run_Minima);
      for I in 1 .. Dis_Tracker.Count loop
         pragma Loop_Invariant (Tracks_Written <= I - 1);
         pragma Loop_Invariant (Confirmed_N <= I - 1 and then Tentative_N <= I - 1);
         pragma Loop_Invariant (Coasting_N <= I - 1 and then Ground_N <= I - 1);
         declare
            Tr : Track renames Dis_Tracker.Table (I);
         begin
            if Tr.Status = Tentative then
               Tentative_N := Tentative_N + 1;
            else
               Confirmed_N := Confirmed_N + 1;
               if Tr.Ground then
                  Ground_N := Ground_N + 1;
               elsif Coasting (Tr, T) then
                  Coasting_N := Coasting_N + 1;
               end if;
               if Dis_Out.Len > Dis_Out.Capacity - Reserve then
                  Truncated := True;
               else
                  declare
                     Lat : Lat_E7;
                     Lon : Lon_E7;
                  begin
                     Position_At (Tr, T, Lat, Lon);
                     Put ("T ");
                     Put_Hex6 (Tr.Addr);
                     Put_Char (' ');
                     Put_Int (Lat);
                     Put_Char (' ');
                     Put_Int (Lon);
                     Put_Char (' ');
                     if Tr.Alt_Known then
                        Put_Int (Round_Ft (Altitude_At (Tr, T)));
                     else
                        Put_Char ('-');
                     end if;
                     Put_Char (' ');
                     Put_Int (Tr.Ve);
                     Put_Char (' ');
                     Put_Int (Tr.Vn);
                     Put_Char (' ');
                     Put_Char (if Tr.Ground then 'G' elsif Coasting (Tr, T) then 'C' else 'A');
                     Put_Char (' ');
                     Put_Int (Age_At (Tr, T));
                     Put_Nl;
                     Tracks_Written := Tracks_Written + 1;
                  end;
               end if;
            end if;
         end;
      end loop;
      for I in 1 .. Dis_Alert.Alert_Count loop
         pragma Loop_Invariant (Pairs_Written <= I - 1);
         declare
            A : Dis_Alert.Alert renames Dis_Alert.Alerts (I);
         begin
            if Is_Shown (A.Last, T) then
               if Dis_Out.Len > Dis_Out.Capacity - Reserve then
                  Truncated := True;
               else
                  Put ("P ");
                  Put_Hex6 (A.A);
                  Put_Char (' ');
                  Put_Hex6 (A.B);
                  Put_Char (' ');
                  Put_Int (A.First);
                  Put_Char (' ');
                  Put_Int (A.Last);
                  Put_Char (' ');
                  Put_Char (if Is_Now (A.Last, T) then '1' else '0');
                  Put_Char (' ');
                  Put_Int (A.Ttl);
                  Put_Nl;
                  Pairs_Written := Pairs_Written + 1;
               end if;
            end if;
         end;
      end loop;
      declare
         S : constant Dis_Alert.Stats := Dis_Alert.Last_Stats;
         Degraded : constant Boolean := S.Incomplete or else Truncated or else Dis_Out.Overflow;
      begin
         Put ("H");
         Put_Kv ("wall_ms", W.Wall_Ms);
         Put_Kv ("input_age_ms", W.Input_Age_Ms);
         Put_Kv ("cycle_us", W.Cycle_Us);
         Put (if Degraded then " status=degraded" else " status=ok");
         Put_Kv ("confirmed", I64 (Confirmed_N));
         Put_Kv ("tentative", I64 (Tentative_N));
         Put_Kv ("coasting", I64 (Coasting_N));
         Put_Kv ("ground", I64 (Ground_N));
         Put_Kv ("frames", Cnt.Frames);
         Put_Kv ("bytes_discarded", Cnt.Bytes_Discarded);
         Put_Kv ("frames_not_message", Cnt.Frames_Not_Message);
         Put_Kv ("payloads_refused", Cnt.Payloads_Refused);
         Put_Kv ("payloads_not_ads", Cnt.Payloads_Not_Ads);
         Put_Kv ("records", Cnt.Records);
         Put_Kv ("records_dropped", Cnt.Records_Dropped);
         Put_Kv ("reports_in", Cnt.Reports_In);
         Put_Kv ("accepted", Cnt.Accepted);
         Put_Kv ("refused_non_icao", Cnt.Refused_Non_Icao);
         Put_Kv ("refused_source", Cnt.Refused_Source);
         Put_Kv ("refused_stale", Cnt.Refused_Stale);
         Put_Kv ("refused_out_of_order", Cnt.Refused_Out_Of_Order);
         Put_Kv ("refused_duplicate_time", Cnt.Refused_Duplicate_Time);
         Put_Kv ("refused_clock_ahead", Cnt.Refused_Clock_Ahead);
         Put_Kv ("refused_clock_behind", Cnt.Refused_Clock_Behind);
         Put_Kv ("refused_capacity", Cnt.Refused_Capacity);
         Put_Kv ("ground_no_track", Cnt.Ground_No_Track);
         Put_Kv ("gate_rejects", Cnt.Gate_Rejects);
         Put_Kv ("reinits", Cnt.Reinits);
         Put_Kv ("tentative_restarts", Cnt.Tentative_Restarts);
         Put_Kv ("confirmations", Cnt.Confirmations);
         Put_Kv ("dropped", Cnt.Dropped);
         Put_Kv ("tentative_expired", Cnt.Tentative_Expired);
         Put_Kv ("clock_rebases", Cnt.Clock_Rebases);
         Put_Kv ("ca_tracks", I64 (S.Tracks));
         Put_Kv ("ca_considered", I64 (S.Considered));
         Put_Kv ("ca_tested", I64 (S.Tested));
         Put_Kv ("ca_in_conflict", I64 (S.In_Conflict));
         Put_Kv ("ca_vfr", I64 (S.Vfr));
         Put_Kv ("ca_not_scanned", I64 (S.Not_Scanned));
         Put_Kv ("ca_incomplete", (if S.Incomplete then 1 else 0));
         Put_Kv ("pairs_open", I64 (Pairs_Written));
         Put_Kv ("pairs_held", I64 (S.Held));
         Put_Kv ("pairs_opened", Cnt.Pairs_Opened);
         Put_Kv ("pairs_closed", Cnt.Pairs_Closed);
         Put_Nl;
      end;
      Put ("E ");
      Put_Int (T);
      Put_Char (' ');
      Put_Int (I64 (Tracks_Written));
      Put_Char (' ');
      Put_Int (I64 (Pairs_Written));
      Put_Nl;
      Last_Cycle := T;
      Next_Cycle := T + Cycle_Ms;
      Cycles := (if Cycles < Natural'Last then Cycles + 1 else Cycles);
   end Emit_Cycle;

   procedure Write_Heartbeat (W : Wall_Info) is
   begin
      Dis_Out.Reset;
      Put ("K ");
      Put_Int (W.Wall_Ms);
      Put_Char (' ');
      Put_Int (W.Input_Age_Ms);
      Put_Char (' ');
      Put_Int (Last_Cycle);
      Put_Nl;
   end Write_Heartbeat;

   procedure Write_End (Reason : String) is
   begin
      Dis_Out.Reset;
      Put ("Z ");
      Put_Int (Last_Cycle);
      Put_Char (' ');
      Put (Reason);
      Put_Nl;
   end Write_End;

end Dis_Engine;
