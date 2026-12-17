--  Basic types of the SPARK thread. Every number the thread computes is an integer of a stated
--  range; there is no floating point anywhere (SPEC DIS-11).

--  REQ: OA-DIS-024
--  REQ: OA-DIS-025
package Dis_Types
  with SPARK_Mode, Pure
is
   type Byte is mod 2**8;
   type Byte_Array is array (Natural range <>) of Byte;
   type U32 is mod 2**32;

   subtype I64 is Long_Long_Integer;

   --  Time in milliseconds of the input's own clock. An i64 count of nanoseconds divided by one
   --  million is always inside this range.
   subtype Time_Ms is I64 range -(2**44) .. 2**44;

   --  A time since a report, in milliseconds. Longer than this is never predicted over.
   Max_Age_Ms : constant := 400_000;
   subtype Age_Ms is I64 range 0 .. Max_Age_Ms;

   --  The 24-bit Mode S address.
   subtype Addr_T is I64 range 0 .. 16#FF_FFFF#;

   --  Position in 1e-7 degree.
   subtype Lat_E7 is I64 range -900_000_000 .. 900_000_000;
   subtype Lon_E7 is I64 range -1_800_000_000 .. 1_800_000_000;

   --  Lengths in millimetres, speeds in millimetres per second, altitudes in thousandths of a foot.
   subtype Mm is I64 range -(2**36) .. 2**36;
   subtype Mmps is I64 range -(2**23) .. 2**23;
   subtype Mft is I64 range -(2**42) .. 2**42;

   --  Counts that only grow. They stop at the top of their range instead of wrapping.
   Count_Max : constant := 2**60;
   subtype Count_T is I64 range 0 .. Count_Max;

   function Bump (C : Count_T) return Count_T
   is (if C < Count_Max then C + 1 else C);

   function Clamp (X, Lo, Hi : I64) return I64
   is (if X < Lo then Lo elsif X > Hi then Hi else X)
   with Pre => Lo <= Hi, Post => Clamp'Result in Lo .. Hi;

end Dis_Types;
