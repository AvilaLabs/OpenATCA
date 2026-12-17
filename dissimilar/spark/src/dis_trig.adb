package body Dis_Trig
  with SPARK_Mode
is

   --  pi * 2**32, rounded.
   Pi_Q32 : constant := 13_493_037_705;

   subtype Quarter is Natural range 0 .. 900;
   type Quarter_Table is array (Quarter) of Fix;

   subtype Div_T is I64 range 6 .. 156;
   type Div_Array is array (1 .. 6) of Div_T;
   --  (2n)(2n+1) for n = 6 down to 1: the nested form of the sine series.
   Divisors : constant Div_Array := (156, 110, 72, 42, 20, 6);

   --  sin (K tenths of a degree) in 2**30, for K up to 900, by the series
   --  x (1 - x2/6 (1 - x2/20 (1 - x2/42 (1 - x2/72 (1 - x2/110 (1 - x2/156)))))).
   function Sin_Series (K : Quarter) return Fix is
      --  x = K * pi / 1800 in 2**30 (pi/2 is 1,686,629,713.7).
      X  : constant I64 range 0 .. 1_686_629_714 := (I64 (K) * Pi_Q32 + 3_600) / 7_200;
      X2 : constant I64 range 0 .. 2_649_351_758 := Clamp ((X * X + 2**29) / 2**30, 0, 2_649_351_758);
      T  : I64 range 0 .. One := One;
   begin
      for I in Div_Array'Range loop
         T := One - ((X2 * T) / One) / Divisors (I);
      end loop;
      return Clamp ((X * T) / One, 0, One);
   end Sin_Series;

   function Build return Quarter_Table is
      Result : Quarter_Table := (others => 0);
   begin
      for K in Quarter loop
         Result (K) := Sin_Series (K);
      end loop;
      return Result;
   end Build;

   Table : constant Quarter_Table := Build;

   function Sin_Tenth (A : Tenth) return Fix is
   begin
      if A <= 900 then
         return Table (A);
      elsif A <= 1800 then
         return Table (1800 - A);
      elsif A <= 2700 then
         return -Table (A - 1800);
      else
         return -Table (3600 - A);
      end if;
   end Sin_Tenth;

   function Cos_Tenth (A : Tenth) return Fix is
   begin
      return Sin_Tenth ((A + 900) mod 3600);
   end Cos_Tenth;

   function Cos_E7 (Angle : I64) return Fix is
      Whole : constant I64 := 3_600_000_000;
      M     : constant I64 range 0 .. Whole - 1 := Angle mod Whole;
      Idx   : constant Tenth := Natural (M / 1_000_000);
      Frac  : constant I64 range 0 .. 999_999 := M mod 1_000_000;
      C0    : constant Fix := Cos_Tenth (Idx);
      C1    : constant Fix := Cos_Tenth ((Idx + 1) mod 3600);
   begin
      return Clamp (C0 + ((C1 - C0) * Frac) / 1_000_000, -One, One);
   end Cos_E7;

end Dis_Trig;
