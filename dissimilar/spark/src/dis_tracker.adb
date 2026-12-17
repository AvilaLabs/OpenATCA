with Dis_Geo;   use Dis_Geo;
with Dis_Trig;  use Dis_Trig;

package body Dis_Tracker
  with SPARK_Mode
is

   --  Position half-width in mm from the report's NACp, else its NIC, else 926 m (DIS-12). The
   --  figures are the bounds of the DO-260B tables: EPU for NACp, the containment radius for NIC.
   function Base_Hw (Nacp, Nic : Natural) return Hw_Pos_T is
   begin
      case Nacp is
         when 11 => return 3_000;
         when 10 => return 10_000;
         when 9  => return 30_000;
         when 8  => return 93_000;
         when 7  => return 185_000;
         when 6  => return 556_000;
         when 5  => return 926_000;
         when 4  => return 1_852_000;
         when 3  => return 3_704_000;
         when 2  => return 7_408_000;
         when 1  => return 18_520_000;
         when others =>
            case Nic is
               when 11 => return 7_500;
               when 10 => return 25_000;
               when 9  => return 75_000;
               when 8  => return 185_000;
               when 7  => return 370_000;
               when 6  => return 1_111_000;
               when 5  => return 1_852_000;
               when 4  => return 3_704_000;
               when 3  => return 7_408_000;
               when 2  => return 14_816_000;
               when 1  => return 37_040_000;
               when others => return 926_000;
            end case;
      end case;
   end Base_Hw;

   --  Velocity half-width in mm/s from the NACv, else 10 m/s (DIS-12).
   function Nacv_Hw (Nacv : Natural) return Hw_Vel_T is
   begin
      case Nacv is
         when 4 => return 300;
         when 3 => return 1_000;
         when 2 => return 3_000;
         when others => return 10_000;
      end case;
   end Nacv_Hw;

   Unknown_Vel_Hw : constant Hw_Vel_T := 300_000;   --  DIS-12: zero with a 300 m/s interval

   --  Ground speed in 0.1 kt as mm/s.
   function Speed_Mmps (Gs : Natural) return I64
   is ((I64 (Gs) * 1_852 + 18) / 36)
   with Pre => Gs <= 65_534, Post => Speed_Mmps'Result in 0 .. 3_400_000;

   --  X / D rounded to the nearest, halves away from zero.
   function Round_Div (X : I64; D : I64) return I64
   is (if X >= 0 then (X + D / 2) / D else -((-X + D / 2) / D))
   with Pre => X in -(2**62) .. 2**62 and then D in 1 .. 2**31,
        Post => Round_Div'Result in -(2**62) .. 2**62;

   function Ceil_Div_1000 (X : I64) return I64
   is ((X + 999) / 1000)
   with Pre => X in 0 .. 2**50, Post => Ceil_Div_1000'Result >= 0;

   --  What a track has of a value: the report's, else the one carried from within 120 s.
   function Effective (Reported : Natural; C : Carried; Now : Time_Ms) return Natural
   is (if Reported /= 255 then Reported
       elsif C.Value /= 255 and then Now - C.Time <= Carry_Ms and then Now - C.Time >= 0
       then C.Value
       else 255);

   --  A report's position half-width for the gate: its interval from the NACp or NIC, widened by
   --  the speed times 0.5 s (DIS-12a) when the report states a speed.
   function Report_Hw (Carry_Nacp, Carry_Nic : Carried; R : Report) return Hw_Pos_T is
      Base : constant Hw_Pos_T :=
        Base_Hw (Effective (R.Nacp, Carry_Nacp, R.Time), Effective (R.Nic, Carry_Nic, R.Time));
      Wid  : constant I64 := (if R.Vel_Known then Speed_Mmps (R.Gs) / 2 else 0);
   begin
      return Base + Wid;
   end Report_Hw;

   --  A new track from one report: tentative, with the report's velocity or none.
   function Start (R : Report) return Track
   with Post => Start'Result.Time = R.Time
   is
      T : Track;
   begin
      T.Addr := R.Addr;
      T.Status := Tentative;
      T.Ground := R.Ground;
      T.Time := R.Time;
      T.First_Time := R.Time;
      T.Lat := R.Lat;
      T.Lon := R.Lon;
      T.Nacp := (Value => R.Nacp, Time => R.Time);
      T.Nic := (Value => R.Nic, Time => R.Time);
      T.Nacv := (Value => R.Nacv, Time => R.Time);
      if R.Vel_Known then
         T.Ve := Round_Div (Speed_Mmps (R.Gs) * Sin_Tenth (R.Trk), One);
         T.Vn := Round_Div (Speed_Mmps (R.Gs) * Cos_Tenth (R.Trk), One);
         T.Hw_Vel := Nacv_Hw (R.Nacv);
      else
         T.Ve := 0;
         T.Vn := 0;
         T.Hw_Vel := Unknown_Vel_Hw;
      end if;
      T.Hw_Pos := Report_Hw ((255, 0), (255, 0), R) ;
      T.Alt_Known := R.Alt_Known;
      T.Alt := (if R.Alt_Known then I64 (R.Alt_Ft) * 1000 else 0);
      if R.Vr_Known then
         T.Vr := Clamp (R.Vr_Fpm, -1_000_000, 1_000_000);
         T.Rate_Hw := 100;
      else
         T.Vr := 0;
         T.Rate_Hw := 500;
      end if;
      T.Code_Known := R.Code_Known;
      T.Code := R.Code;
      T.Code_Time := R.Time;
      T.Ch_Valid := False;
      return T;
   end Start;

   --  DIS-14: the report's position interval meets the predicted interval (a box per axis) of the
   --  track at the report's time, widened by 6 m/s2 over dt squared for a manoeuvre (a
   --  displacement of 3 dt^2 m).
   function Fits (T : Track; R : Report) return Boolean
   with Post => (if Fits'Result then R.Time > T.Time and then R.Time - T.Time <= Max_Age_Ms)
   is
   begin
      if R.Time <= T.Time or else R.Time - T.Time > Max_Age_Ms then
         return False;
      end if;
      declare
         Dt    : constant Age_Ms := R.Time - T.Time;
         Sn    : constant Scale_T := Lat_Scale (T.Lat);
         Se    : constant Scale_T := Lon_Scale (T.Lat);
         Ex    : constant I64 := East_Mm (T.Lon, R.Lon, Se) - (T.Ve * Dt) / 1000;
         Ny    : constant I64 := North_Mm (T.Lat, R.Lat, Sn) - (T.Vn * Dt) / 1000;
         Allow : constant I64 :=
           T.Hw_Pos + Report_Hw (T.Nacp, T.Nic, R) + Ceil_Div_1000 (T.Hw_Vel * Dt)
           + (3 * Dt * Dt) / 1000;
      begin
         return abs Ex <= Allow and then abs Ny <= Allow;
      end;
   end Fits;

   --  Take the report into the track (it fits, and is later than the track's last).
   procedure Accept_Report (T : in out Track; R : Report)
   with Pre => R.Time > T.Time and then R.Time - T.Time <= Max_Age_Ms
   is
      Dt   : constant Age_Ms := R.Time - T.Time;
      Eff_Nacp : constant Natural := Effective (R.Nacp, T.Nacp, R.Time);
      Eff_Nic  : constant Natural := Effective (R.Nic, T.Nic, R.Time);
      Eff_Nacv : constant Natural := Effective (R.Nacv, T.Nacv, R.Time);
      Base : constant Hw_Pos_T := Base_Hw (Eff_Nacp, Eff_Nic);
      Spd  : I64 range 0 .. 12_000_000;
      Was_First : constant Time_Ms := T.First_Time;
      Old  : constant Track := T;
   begin
      if R.Vel_Known then
         T.Ve := Round_Div (Speed_Mmps (R.Gs) * Sin_Tenth (R.Trk), One);
         T.Vn := Round_Div (Speed_Mmps (R.Gs) * Cos_Tenth (R.Trk), One);
         T.Hw_Vel := Nacv_Hw (Eff_Nacv);
         Spd := Speed_Mmps (R.Gs);
      elsif Dt >= 1_000 and then Dt <= 20_000 then
         --  The difference of the last two accepted positions.
         declare
            Se : constant Scale_T := Lon_Scale (Old.Lat);
            Sn : constant Scale_T := Lat_Scale (Old.Lat);
            Ve : constant I64 := Clamp ((East_Mm (Old.Lon, R.Lon, Se) * 1000) / Dt,
                                        -(2**22), 2**22);
            Vn : constant I64 := Clamp ((North_Mm (Old.Lat, R.Lat, Sn) * 1000) / Dt,
                                        -(2**22), 2**22);
         begin
            T.Ve := Ve;
            T.Vn := Vn;
            T.Hw_Vel := Clamp (((Old.Hw_Pos + Base) * 1000) / Dt, 0, Hw_Vel_T'Last);
            Spd := abs Ve + abs Vn;
         end;
      else
         T.Ve := 0;
         T.Vn := 0;
         T.Hw_Vel := Unknown_Vel_Hw;
         Spd := 0;
      end if;
      T.Hw_Pos := Clamp (Base + Spd / 2, 0, Hw_Pos_T'Last);
      T.Time := R.Time;
      T.Lat := R.Lat;
      T.Lon := R.Lon;
      T.Ground := R.Ground;
      if R.Nacp /= 255 then
         T.Nacp := (Value => R.Nacp, Time => R.Time);
      end if;
      if R.Nic /= 255 then
         T.Nic := (Value => R.Nic, Time => R.Time);
      end if;
      if R.Nacv /= 255 then
         T.Nacv := (Value => R.Nacv, Time => R.Time);
      end if;
      T.Alt_Known := R.Alt_Known;
      T.Alt := (if R.Alt_Known then I64 (R.Alt_Ft) * 1000 else 0);
      if R.Vr_Known then
         T.Vr := Clamp (R.Vr_Fpm, -1_000_000, 1_000_000);
         T.Rate_Hw := 100;
      else
         T.Vr := 0;
         T.Rate_Hw := 500;
      end if;
      if R.Code_Known then
         T.Code_Known := True;
         T.Code := R.Code;
         T.Code_Time := R.Time;
      end if;
      T.Ch_Valid := False;
      Cnt.Accepted := Bump (Cnt.Accepted);
      if T.Status = Tentative and then R.Time - Was_First <= Confirm_Ms then
         T.Status := Confirmed;
         Cnt.Confirmations := Bump (Cnt.Confirmations);
      end if;
   end Accept_Report;

   --  First index whose address is not less than Addr: Count + 1 when there is none.
   function Lower_Bound (Addr : Addr_T) return Positive is
      Lo : Positive := 1;
      Hi : Positive := Count + 1;
   begin
      while Lo < Hi loop
         pragma Loop_Invariant (Lo >= 1 and then Lo <= Hi and then Hi <= Count + 1);
         pragma Loop_Variant (Decreases => Hi - Lo);
         declare
            Mid : constant Positive := Lo + (Hi - Lo) / 2;
         begin
            if Table (Mid).Addr < Addr then
               Lo := Mid + 1;
            else
               Hi := Mid;
            end if;
         end;
      end loop;
      return Lo;
   end Lower_Bound;

   procedure Insert (Pos : Positive; T : Track)
   with Pre => Count < Max_Tracks and then Pos <= Count + 1
   is
   begin
      if Pos <= Count then
         Table (Pos + 1 .. Count + 1) := Table (Pos .. Count);
      end if;
      Table (Pos) := T;
      Count := Count + 1;
   end Insert;

   procedure Clear is
   begin
      Count := 0;
   end Clear;

   procedure Update (Pos : Positive; R : Report)
   with Pre => Pos <= Count
   is
      T : Track := Table (Pos);
   begin
      if R.Time < T.Time then
         Cnt.Refused_Out_Of_Order := Bump (Cnt.Refused_Out_Of_Order);
      elsif R.Time = T.Time then
         Cnt.Refused_Duplicate_Time := Bump (Cnt.Refused_Duplicate_Time);
      elsif R.Time - T.Time > Max_Age_Ms
        or else (T.Status = Tentative and then R.Time - T.First_Time > Confirm_Ms)
      then
         --  A tentative track whose second report came too late starts again with this one; a
         --  track this old would have been dropped.
         if T.Status = Tentative then
            Cnt.Tentative_Restarts := Bump (Cnt.Tentative_Restarts);
         else
            Cnt.Dropped := Bump (Cnt.Dropped);
         end if;
         Table (Pos) := Start (R);
         Cnt.Accepted := Bump (Cnt.Accepted);
      elsif Fits (T, R) then
         Accept_Report (T, R);
         Table (Pos) := T;
      else
         Cnt.Gate_Rejects := Bump (Cnt.Gate_Rejects);
         if T.Ch_Valid and then Fits (Start (T.Ch), R) then
            --  A second report that fits the challenger replaces the track.
            declare
               N : Track := Start (T.Ch);
            begin
               Accept_Report (N, R);
               N.Status := Confirmed;
               N.Code_Known := N.Code_Known or else T.Code_Known;
               Table (Pos) := N;
               Cnt.Reinits := Bump (Cnt.Reinits);
            end;
         else
            T.Ch := R;
            T.Ch_Valid := True;
            Table (Pos) := T;
         end if;
      end if;
   end Update;

   procedure Process (R : Report) is
      Pos : constant Positive := Lower_Bound (R.Addr);
   begin
      if Pos <= Count and then Table (Pos).Addr = R.Addr then
         Update (Pos, R);
      elsif R.Ground then
         --  DIS-17: a report on the ground never makes a track.
         Cnt.Ground_No_Track := Bump (Cnt.Ground_No_Track);
      elsif Count = Max_Tracks then
         Cnt.Refused_Capacity := Bump (Cnt.Refused_Capacity);
      else
         Insert (Pos, Start (R));
         Cnt.Accepted := Bump (Cnt.Accepted);
      end if;
   end Process;

   procedure Expire (Cycle : Time_Ms) is
      W : Natural := 0;
   begin
      for I in 1 .. Count loop
         pragma Loop_Invariant (W <= I - 1);
         if Cycle - Table (I).Time >= Drop_Ms then
            if Table (I).Status = Confirmed then
               Cnt.Dropped := Bump (Cnt.Dropped);
            else
               Cnt.Tentative_Expired := Bump (Cnt.Tentative_Expired);
            end if;
         else
            W := W + 1;
            if W /= I then
               Table (W) := Table (I);
            end if;
         end if;
      end loop;
      Count := W;
   end Expire;

   procedure Position_At (T : Track; Cycle : Time_Ms; Lat : out Lat_E7; Lon : out Lon_E7) is
      Age : constant Age_Ms := Age_At (T, Cycle);
      Sn  : constant Scale_T := Lat_Scale (T.Lat);
      Se  : constant Scale_T := Lon_Scale (T.Lat);
   begin
      Lat := Move_Lat (T.Lat, (T.Vn * Age) / 1000, Sn);
      Lon := Move_Lon (T.Lon, (T.Ve * Age) / 1000, Se);
   end Position_At;

   function Altitude_At (T : Track; Cycle : Time_Ms) return Mft is
      Age : constant Age_Ms := Age_At (T, Cycle);
   begin
      return Clamp (T.Alt + (T.Vr * Age) / 60, -(2**42), 2**42);
   end Altitude_At;

   function Hw_Pos_At (T : Track; Cycle : Time_Ms) return I64 is
      Age : constant Age_Ms := Age_At (T, Cycle);
   begin
      return T.Hw_Pos + Ceil_Div_1000 (T.Hw_Vel * Age);
   end Hw_Pos_At;

   function Hw_Alt60_At (T : Track; Cycle : Time_Ms) return I64 is
      Age : constant Age_Ms := Age_At (T, Cycle);
   begin
      return 3_000_000 + T.Rate_Hw * Age;
   end Hw_Alt60_At;

end Dis_Tracker;
