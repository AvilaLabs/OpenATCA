--  The block being written: ASCII lines in a buffer that the driver writes out as one piece
--  (SPEC DIS-40). A line that does not fit is left out and the overflow is flagged, so the cycle
--  is reported degraded (DIS-42) and never a partial line.

with Dis_Types; use Dis_Types;

--  REQ: OA-DIS-024
--  REQ: OA-DIS-025
package Dis_Out
  with SPARK_Mode
is
   Capacity : constant := 2**23;

   Buf      : Byte_Array (0 .. Capacity - 1) := [others => 0];
   Len      : Natural range 0 .. Capacity := 0;
   Overflow : Boolean := False;

   procedure Reset
   with Post => Len = 0 and then not Overflow;

   --  The length of the block so far, to cut back to when a line does not fit.
   procedure Cut_To (Mark : Natural)
   with Pre => Mark <= Len, Post => Len = Mark;

   procedure Put (S : String)
   with Post => Len >= Len'Old;

   procedure Put_Char (C : Character)
   with Post => Len >= Len'Old;

   --  A number in decimal.
   procedure Put_Int (V : I64)
   with Pre => V in -(2**62) .. 2**62, Post => Len >= Len'Old;

   --  An address as six hexadecimal digits in lower case.
   procedure Put_Hex6 (V : Addr_T)
   with Post => Len >= Len'Old;

   --  " key=value".
   procedure Put_Kv (Key : String; V : I64)
   with Pre => V in -(2**62) .. 2**62, Post => Len >= Len'Old;

end Dis_Out;
