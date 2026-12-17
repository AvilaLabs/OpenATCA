--  Sine and cosine by integer tables built by an integer series (SPEC DIS-11). Angles are whole
--  tenths of a degree, results are fractions of 2**30.

with Dis_Types; use Dis_Types;

--  REQ: OA-DIS-024
--  REQ: OA-DIS-025
package Dis_Trig
  with SPARK_Mode
is
   One : constant := 2**30;
   subtype Fix is I64 range -One .. One;
   subtype Tenth is Natural range 0 .. 3599;

   function Sin_Tenth (A : Tenth) return Fix;
   function Cos_Tenth (A : Tenth) return Fix;

   --  Cosine of an angle in 1e-7 degree, any angle in the range, by linear interpolation between
   --  the table's tenths of a degree.
   function Cos_E7 (Angle : I64) return Fix
   with Pre => Angle in -(2**41) .. 2**41;

end Dis_Trig;
