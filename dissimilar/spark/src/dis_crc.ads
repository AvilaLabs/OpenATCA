--  CRC-32 as in IEEE 802.3 and ZIP, the check of an OAF1 frame (SPEC DIS-1).
--

with Dis_Types; use Dis_Types;

--  REQ: OA-DIS-030
--  REQ: OA-DIS-025
package Dis_Crc
  with SPARK_Mode
is
   --  The CRC of Data (First .. Last), empty when Last is First - 1.
   function Crc32 (Data : Byte_Array; First : Natural; Last : Integer) return U32
   with Pre => Data'Last < 2**30 and then First >= Data'First and then Last <= Data'Last and then First <= Last + 1
               and then First <= Natural'Last - 1;

end Dis_Crc;
