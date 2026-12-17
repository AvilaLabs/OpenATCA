package body Dis_Crc
  with SPARK_Mode
is

   type Table_T is array (Byte) of U32;

   function Build return Table_T is
      T : Table_T := (others => 0);
      C : U32;
   begin
      for N in Byte loop
         C := U32 (N);
         for K in 1 .. 8 loop
            if (C and 1) = 1 then
               C := 16#EDB8_8320# xor (C / 2);
            else
               C := C / 2;
            end if;
         end loop;
         T (N) := C;
      end loop;
      return T;
   end Build;

   Table : constant Table_T := Build;

   function Crc32 (Data : Byte_Array; First : Natural; Last : Integer) return U32 is
      C : U32 := 16#FFFF_FFFF#;
   begin
      if Last < First then
         return 0;
      end if;
      for I in First .. Last loop
         C := Table (Byte ((C xor U32 (Data (I))) and 16#FF#)) xor (C / 256);
      end loop;
      return C xor 16#FFFF_FFFF#;
   end Crc32;

end Dis_Crc;
