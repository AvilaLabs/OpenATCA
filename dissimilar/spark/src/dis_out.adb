package body Dis_Out
  with SPARK_Mode
is

   procedure Reset is
   begin
      Len := 0;
      Overflow := False;
   end Reset;

   procedure Cut_To (Mark : Natural) is
   begin
      Len := Mark;
   end Cut_To;

   procedure Put_Char (C : Character) is
   begin
      if Len < Capacity then
         Buf (Len) := Byte (Character'Pos (C));
         Len := Len + 1;
      else
         Overflow := True;
      end if;
   end Put_Char;

   procedure Put (S : String) is
   begin
      if S'Length <= Capacity - Len then
         for I in S'Range loop
            pragma Loop_Invariant (Len <= Capacity - (S'Last - I + 1));
            pragma Loop_Invariant (Len >= Len'Loop_Entry);
            Buf (Len) := Byte (Character'Pos (S (I)));
            Len := Len + 1;
         end loop;
      else
         Overflow := True;
      end if;
   end Put;

   procedure Put_Int (V : I64) is
      Digits_Buf : String (1 .. 20) := (others => '0');
      N          : Natural := 0;
      X          : I64 := abs V;
   begin
      if V < 0 then
         Put_Char ('-');
      end if;
      if X = 0 then
         Put_Char ('0');
         return;
      end if;
      --  An I64 up to 2**62 has 19 digits at most.
      for K in 1 .. 19 loop
         Digits_Buf (K) := Character'Val (Character'Pos ('0') + Natural (X mod 10));
         N := K;
         X := X / 10;
         exit when X = 0;
      end loop;
      for I in reverse 1 .. N loop
         pragma Loop_Invariant (Len >= Len'Loop_Entry);
         Put_Char (Digits_Buf (I));
      end loop;
   end Put_Int;

   procedure Put_Hex6 (V : Addr_T) is
      Hex : constant String := "0123456789abcdef";
      X   : I64 := V;
      S   : String (1 .. 6) := (others => '0');
   begin
      for I in reverse 1 .. 6 loop
         S (I) := Hex (Natural (X mod 16) + 1);
         X := X / 16;
      end loop;
      Put (S);
   end Put_Hex6;

   procedure Put_Kv (Key : String; V : I64) is
   begin
      Put_Char (' ');
      Put (Key);
      Put_Char ('=');
      Put_Int (V);
   end Put_Kv;

end Dis_Out;
