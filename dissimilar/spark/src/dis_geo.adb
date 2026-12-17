with Dis_Trig; use Dis_Trig;

package body Dis_Geo
  with SPARK_Mode
is

   function Lat_Scale (Lat : Lat_E7) return Scale_T is
      C2 : constant Fix := Cos_E7 (2 * Lat);
      C4 : constant Fix := Cos_E7 (4 * Lat);
   begin
      return Clamp (111_132_954 - (559_822 * C2) / One + (1_175 * C4) / One,
                    Min_Lon_Scale, 112_000_000);
   end Lat_Scale;

   function Lon_Scale (Lat : Lat_E7) return Scale_T is
      C1 : constant Fix := Cos_E7 (Lat);
      C3 : constant Fix := Cos_E7 (3 * Lat);
      C5 : constant Fix := Cos_E7 (5 * Lat);
   begin
      return Clamp ((111_412_840 * C1) / One - (93_500 * C3) / One + (118 * C5) / One,
                    Min_Lon_Scale, 112_000_000);
   end Lon_Scale;

   function Lon_Diff (From, To : Lon_E7) return I64 is
      D : constant I64 := To - From;
   begin
      if D > 1_800_000_000 then
         return D - 3_600_000_000;
      elsif D < -1_800_000_000 then
         return D + 3_600_000_000;
      else
         return D;
      end if;
   end Lon_Diff;

   function East_Mm (From, To : Lon_E7; Scale : Scale_T) return Mm is
   begin
      return (Lon_Diff (From, To) * Scale) / 10_000_000;
   end East_Mm;

   function North_Mm (From, To : Lat_E7; Scale : Scale_T) return Mm is
   begin
      return ((To - From) * Scale) / 10_000_000;
   end North_Mm;

   function Move_Lat (Lat : Lat_E7; North : Mm; Scale : Scale_T) return Lat_E7 is
   begin
      return Clamp (Lat + (North * 10_000_000) / Scale, -900_000_000, 900_000_000);
   end Move_Lat;

   function Move_Lon (Lon : Lon_E7; East : Mm; Scale : Scale_T) return Lon_E7 is
      D : constant I64 := (East * 10_000_000) / Scale;
   begin
      return ((Lon + D + 1_800_000_000) mod 3_600_000_000) - 1_800_000_000;
   end Move_Lon;

end Dis_Geo;
