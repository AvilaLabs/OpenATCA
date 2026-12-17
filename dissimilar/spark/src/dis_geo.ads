--  Lengths of a degree from the WGS-84 series and the moves they give (SPEC DIS-11). All in
--  integers: positions in 1e-7 degree, lengths in millimetres.

with Dis_Types; use Dis_Types;

--  REQ: OA-DIS-024
--  REQ: OA-DIS-025
package Dis_Geo
  with SPARK_Mode
is
   --  Millimetres in one degree. A degree of longitude never counts as less than 100 m, so that
   --  a position near a pole still divides.
   subtype Scale_T is I64 range 100_000 .. 112_000_000;

   Min_Lon_Scale : constant := 100_000;

   --  111,132.954 - 559.822 cos 2phi + 1.175 cos 4phi metres.
   function Lat_Scale (Lat : Lat_E7) return Scale_T;

   --  111,412.84 cos phi - 93.5 cos 3phi + 0.118 cos 5phi metres.
   function Lon_Scale (Lat : Lat_E7) return Scale_T;

   --  Difference of two longitudes, the short way round the antimeridian.
   function Lon_Diff (From, To : Lon_E7) return I64
   with Post => Lon_Diff'Result in -1_800_000_000 .. 1_800_000_000;

   --  East and north offsets from one position to another, millimetres, at the given scales.
   function East_Mm (From, To : Lon_E7; Scale : Scale_T) return Mm;
   function North_Mm (From, To : Lat_E7; Scale : Scale_T) return Mm;

   --  A position moved by an offset in millimetres.
   function Move_Lat (Lat : Lat_E7; North : Mm; Scale : Scale_T) return Lat_E7;
   function Move_Lon (Lon : Lon_E7; East : Mm; Scale : Scale_T) return Lon_E7;

end Dis_Geo;
