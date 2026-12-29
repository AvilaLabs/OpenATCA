with Dis_Geo;    use Dis_Geo;
with Dis_Report; use Dis_Report;
with Dis_Rules;  use Dis_Rules;
with Dis_Tracker; use Dis_Tracker;

package body Dis_Alert
  with SPARK_Mode
is

   Max_T : constant := Dis_Tracker.Max_Tracks;

   Rows    : constant := 121;
   Cols    : constant := 240;
   N_Cells : constant := Rows * Cols;
   Cell_E7 : constant := 15_000_000;   --  1.5 degree
   subtype Cell_T is Natural range 0 .. N_Cells - 1;

   --  A track at the cycle time, as the alert needs it.
   type Item is record
      Addr       : Addr_T := 0;
      Lat        : Lat_E7 := 0;
      Lon        : Lon_E7 := 0;
      Ve, Vn     : Mmps := 0;
      Sn, Se     : Scale_T := Min_Lon_Scale;
      Hw0        : I64 range 0 .. 2**37 := 0;       --  position half-width at the cycle, mm
      Hv         : I64 range 0 .. 2**28 := 0;     --  velocity half-width, mm/s
      Alt_Known  : Boolean := False;
      Alt60      : I64 range -(2**49) .. 2**49 := 0;   --  60 x altitude at the cycle
      Vr         : Rate_T := 0;
      Hz60       : I64 range 0 .. 2**30 := 0;       --  altitude half-width, 1/60 mft
      Rate_Hw    : I64 range 0 .. 1_000 := 0;
      Upper      : Boolean := False;                --  can be at 41,300 ft (DIS-30a)
      Code_Ok    : Boolean := False;                --  the code counts at this cycle
      Code       : Natural range 0 .. 9_999 := 0;
      Cell       : Cell_T := 0;
   end record;

   type Item_Array is array (1 .. Max_T) of Item;
   Items   : Item_Array;
   N_Items : Natural range 0 .. Max_T := 0;

   --  The counting sort of the items by cell: Order holds item numbers cell by cell, in item
   --  order inside a cell; Cell_Start (C) is the number of items in the cells before C. Every
   --  entry is capped at the table size, so no index is out of range whatever the sums.
   subtype Small is Natural range 0 .. Max_T;
   type Start_Array is array (0 .. N_Cells) of Small;
   Cell_Start : Start_Array := (others => 0);
   type Order_Array is array (1 .. Max_T) of Positive;
   Order : Order_Array := (others => 1);

   type Conflict is record
      A, B : Addr_T := 0;
      Ttl  : I64 range 0 .. Horizon_Ms := 0;
   end record;
   type Conflict_Array is array (1 .. Max_Conflicts) of Conflict;
   Conflicts  : Conflict_Array;
   Conf_Count : Natural range 0 .. Max_Conflicts := 0;

   Scratch : Alert_Array (1 .. Max_Alerts);

   function Key (A, B : Addr_T) return I64 is (A * 2**24 + B);

   function Cell_Of (Lat : Lat_E7; Lon : Lon_E7) return Cell_T is
      Row : constant I64 range 0 .. Rows - 1 := Clamp ((Lat + 900_000_000) / Cell_E7, 0, Rows - 1);
      Col : constant I64 range 0 .. Cols - 1 := ((Lon + 1_800_000_000) / Cell_E7) mod Cols;
   begin
      return Natural (Row * Cols + Col);
   end Cell_Of;

   function Make_Item (T : Track; Cycle : Time_Ms) return Item is
      I : Item;
   begin
      I.Addr := T.Addr;
      Position_At (T, Cycle, I.Lat, I.Lon);
      I.Ve := T.Ve;
      I.Vn := T.Vn;
      I.Sn := Lat_Scale (I.Lat);
      I.Se := Lon_Scale (I.Lat);
      I.Hw0 := Hw_Pos_At (T, Cycle);
      I.Hv := T.Hw_Vel;
      I.Alt_Known := T.Alt_Known;
      if T.Alt_Known then
         I.Alt60 := 60 * Altitude_At (T, Cycle);
      end if;
      I.Vr := T.Vr;
      I.Rate_Hw := T.Rate_Hw;
      I.Hz60 := Hw_Alt60_At (T, Cycle);
      I.Upper := I.Alt_Known
        and then Reaches_Upper (I.Alt60, I.Vr, I.Hz60, I.Rate_Hw);
      I.Code_Ok := Code_Counts (T.Code_Known, T.Code_Time, Cycle);
      I.Code := T.Code;
      I.Cell := Cell_Of (I.Lat, I.Lon);
      return I;
   end Make_Item;

   function Pair_Of (A, B : Item) return Pair_In is
      Se : constant Scale_T := (A.Se + B.Se) / 2;
      Sn : constant Scale_T := (A.Sn + B.Sn) / 2;
   begin
      return (X0      => Clamp (East_Mm (A.Lon, B.Lon, Se), -(2**32), 2**32),
              Y0      => Clamp (North_Mm (A.Lat, B.Lat, Sn), -(2**32), 2**32),
              Vx      => B.Ve - A.Ve,
              Vy      => B.Vn - A.Vn,
              W0      => A.Hw0 + B.Hw0,
              Wv      => A.Hv + B.Hv,
              Z_Known => A.Alt_Known and then B.Alt_Known,
              Z0      => B.Alt60 - A.Alt60,
              Vz      => B.Vr - A.Vr,
              ZW0     => A.Hz60 + B.Hz60,
              Zwv     => A.Rate_Hw + B.Rate_Hw);
   end Pair_Of;

   --  Insertion sort of Conflicts (From .. Conf_Count) by the second address.
   procedure Sort_Tail (From : Positive)
   with Pre => From <= Conf_Count + 1
   is
   begin
      for I in From + 1 .. Conf_Count loop
         pragma Loop_Invariant (I >= From + 1 and then I <= Conf_Count);
         declare
            V : constant Conflict := Conflicts (I);
            J : Natural := I - 1;
         begin
            while J >= From and then Conflicts (J).B > V.B loop
               pragma Loop_Invariant (J >= From and then J <= I - 1);
               pragma Loop_Variant (Decreases => J);
               Conflicts (J + 1) := Conflicts (J);
               J := J - 1;
            end loop;
            Conflicts (J + 1) := V;
         end;
      end loop;
   end Sort_Tail;

   procedure Build_Items (Cycle : Time_Ms) is
   begin
      N_Items := 0;
      for I in 1 .. Dis_Tracker.Count loop
         pragma Loop_Invariant (N_Items <= I - 1);
         if Dis_Tracker.Table (I).Status = Confirmed and then not Dis_Tracker.Table (I).Ground
         then
            N_Items := N_Items + 1;
            Items (N_Items) := Make_Item (Dis_Tracker.Table (I), Cycle);
         end if;
      end loop;
   end Build_Items;

   procedure Grid is
      Fill : Start_Array;
   begin
      Cell_Start := (others => 0);
      for I in 1 .. N_Items loop
         declare
            C : constant Cell_T := Items (I).Cell;
         begin
            Cell_Start (C + 1) := Small'Min (Max_T, Cell_Start (C + 1) + 1);
         end;
      end loop;
      for C in 1 .. N_Cells loop
         Cell_Start (C) := Small'Min (Max_T, Cell_Start (C) + Cell_Start (C - 1));
      end loop;
      Fill := Cell_Start;
      for I in 1 .. N_Items loop
         declare
            C : constant Cell_T := Items (I).Cell;
            P : constant Natural := Fill (C) + 1;
         begin
            if P <= Max_T then
               Order (P) := I;
               Fill (C) := P;
            end if;
         end;
      end loop;
   end Grid;

   function Inc (X : Pair_Count) return Pair_Count
   is (if X < Pair_Budget then X + 1 else X);

   --  Tests one pair and counts it; a pair in conflict that is not two aircraft on 1200 is added
   --  to the conflicts of the cycle.
   procedure Test_One (A, B : Item; M : Minima; S : in out Stats)
   with Post => Conf_Count >= Conf_Count'Old
   is
      P  : constant Pair_In := Pair_Of (A, B);
      PM : constant Minima := Pair_Minima (M, A.Upper or else B.Upper);
   begin
      S.Considered := Inc (S.Considered);
      if Horizon_Possible (P, PM) then
         S.Tested := Inc (S.Tested);
         declare
            Res : constant Pair_Result := Test_Pair (P, PM);
         begin
            if Res.In_Conflict then
               S.In_Conflict := Inc (S.In_Conflict);
               if Raises_No_Alert (A.Code_Ok, B.Code_Ok, A.Code, B.Code) then
                  S.Vfr := Inc (S.Vfr);
               elsif Conf_Count < Max_Conflicts then
                  Conf_Count := Conf_Count + 1;
                  Conflicts (Conf_Count) :=
                    (A => A.Addr, B => B.Addr, Ttl => I64 (Res.First_Seg) * Segment_Ms);
               else
                  S.Incomplete := True;
               end if;
            end if;
         end;
      end if;
   end Test_One;

   --  All the pairs of item I with a later item in its cell and the eight around it. Stops, with
   --  Stop set, when the budget of pair tests is spent.
   procedure Scan_Item (I : Positive; M : Minima; S : in out Stats; Stop : out Boolean)
   with Pre  => I <= N_Items,
        Post => Conf_Count >= Conf_Count'Old
   is
      A   : constant Item := Items (I);
      Row : constant Natural := A.Cell / Cols;
      Col : constant Natural := A.Cell mod Cols;
   begin
      Stop := False;
      for DR in -1 .. 1 loop
         pragma Loop_Invariant (Conf_Count >= Conf_Count'Loop_Entry);
         if Row + DR >= 0 and then Row + DR <= Rows - 1 then
            for DC in -1 .. 1 loop
               pragma Loop_Invariant (Conf_Count >= Conf_Count'Loop_Entry);
               declare
                  C2 : constant Cell_T := (Row + DR) * Cols + (Col + DC + Cols) mod Cols;
               begin
                  for K in Cell_Start (C2) + 1 .. Cell_Start (C2 + 1) loop
                     pragma Loop_Invariant (Conf_Count >= Conf_Count'Loop_Entry);
                     declare
                        J : constant Positive := Order (K);
                     begin
                        if J > I and then J <= N_Items then
                           if S.Considered >= Pair_Budget then
                              Stop := True;
                              return;
                           end if;
                           Test_One (A, Items (J), M, S);
                        end if;
                     end;
                  end loop;
               end;
            end loop;
         end if;
      end loop;
   end Scan_Item;

   procedure Find_Pairs (M : Minima; S : in out Stats) is
      Stop : Boolean;
   begin
      Conf_Count := 0;
      for I in 1 .. N_Items loop
         declare
            Before : constant Natural := Conf_Count;
         begin
            Scan_Item (I, M, S, Stop);
            Sort_Tail (Before + 1);
         end;
         if Stop then
            S.Incomplete := True;
            S.Not_Scanned := N_Items - I + 1;
            return;
         end if;
      end loop;
   end Find_Pairs;

   subtype Alert_Idx is Positive range 1 .. Max_Alerts + 1;
   subtype Conf_Idx is Positive range 1 .. Max_Conflicts + 1;

   --  The old alert I alone (no pair in conflict now): it closes or is kept as it was.
   procedure Old_Only
     (Cycle : Time_Ms; S : in out Stats; I : in out Alert_Idx; W : in out Natural)
   with Pre  => I <= Alert_Count and then W <= Max_Alerts,
        Post => I = I'Old + 1 and then W <= Max_Alerts
   is
   begin
      if Is_Expired (Alerts (I).Last, Cycle) then
         Cnt.Pairs_Closed := Bump (Cnt.Pairs_Closed);
      elsif W < Max_Alerts then
         W := W + 1;
         Scratch (W) := Alerts (I);
      else
         S.Incomplete := True;
      end if;
      I := I + 1;
   end Old_Only;

   --  A pair in conflict, with no old alert (Same False) or with the old alert I of the same pair:
   --  the alert is extended, or a new one is opened.
   procedure New_Step
     (Cycle : Time_Ms; S : in out Stats; I : in out Alert_Idx; J : in out Conf_Idx;
      W : in out Natural; Same : Boolean)
   with Pre  => J <= Conf_Count and then W <= Max_Alerts and then (if Same then I <= Alert_Count),
        Post => J = J'Old + 1 and then W <= Max_Alerts
                and then I >= I'Old and then (if Same then I = I'Old + 1 else I = I'Old)
   is
   begin
      if Same and then not Is_Expired (Alerts (I).Last, Cycle) then
         if W < Max_Alerts then
            W := W + 1;
            Scratch (W) := Alerts (I);
            Scratch (W).Last := Cycle;
         else
            S.Incomplete := True;
         end if;
         I := I + 1;
      else
         if Same then
            Cnt.Pairs_Closed := Bump (Cnt.Pairs_Closed);
            I := I + 1;
         end if;
         if W < Max_Alerts then
            W := W + 1;
            Scratch (W) := (A => Conflicts (J).A, B => Conflicts (J).B, First => Cycle,
                            Last => Cycle, Ttl => Conflicts (J).Ttl);
            Cnt.Pairs_Opened := Bump (Cnt.Pairs_Opened);
         else
            S.Incomplete := True;
         end if;
      end if;
      J := J + 1;
   end New_Step;

   --  Merge the pairs in conflict into the alerts, both ordered by pair (DIS-34): an alert held for
   --  its pair is extended, a pair with none opens one, an alert 120 s past its last cycle in
   --  conflict closes. A pair that raises no alert is not among the conflicts, so its alert is
   --  not extended (DIS-37).
   procedure Merge (Cycle : Time_Ms; S : in out Stats) is
      I : Alert_Idx := 1;    --  next old alert
      J : Conf_Idx := 1;     --  next conflict
      W : Natural range 0 .. Max_Alerts := 0;      --  new alerts written
   begin
      while I <= Alert_Count or else J <= Conf_Count loop
         pragma Loop_Invariant (I <= Alert_Count + 1 and then J <= Conf_Count + 1);
         pragma Loop_Invariant (W <= Max_Alerts);
         pragma Loop_Variant (Increases => I + J);
         if J > Conf_Count then
            Old_Only (Cycle, S, I, W);
         elsif I > Alert_Count then
            New_Step (Cycle, S, I, J, W, False);
         else
            declare
               Ko : constant I64 := Key (Alerts (I).A, Alerts (I).B);
               Kc : constant I64 := Key (Conflicts (J).A, Conflicts (J).B);
            begin
               if Ko < Kc then
                  Old_Only (Cycle, S, I, W);
               elsif Kc < Ko then
                  New_Step (Cycle, S, I, J, W, False);
               else
                  New_Step (Cycle, S, I, J, W, True);
               end if;
            end;
         end if;
      end loop;
      Alerts (1 .. W) := Scratch (1 .. W);
      Alert_Count := W;
   end Merge;

   procedure Run (Cycle : Time_Ms; M : Minima) is
      S     : Stats;
      Shown : Natural range 0 .. Max_Alerts := 0;
   begin
      Build_Items (Cycle);
      Grid;
      S.Tracks := N_Items;
      Find_Pairs (M, S);
      Merge (Cycle, S);
      for I in 1 .. Alert_Count loop
         pragma Loop_Invariant (Shown <= I - 1);
         if Is_Shown (Alerts (I).Last, Cycle) then
            Shown := Shown + 1;
         end if;
      end loop;
      S.Open := Shown;
      S.Held := Alert_Count - Shown;
      Last_Stats := S;
   end Run;

   procedure Clear is
   begin
      Cnt.Pairs_Closed := Count_T'Min (Count_Max, Cnt.Pairs_Closed + I64 (Alert_Count));
      Alert_Count := 0;
   end Clear;

end Dis_Alert;
