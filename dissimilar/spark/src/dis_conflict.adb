package body Dis_Conflict
  with SPARK_Mode
is

   procedure Lemma_Gap_Is_Nearest (Lo, Hi : Coord) is
   begin
      if Lo > 0 then
         pragma Assert (Gap (Lo, Hi) = Lo);
         pragma Assert (for all X in Lo .. Hi => Gap (Lo, Hi) <= abs X);
         pragma Assert (Lo in Lo .. Hi and then Gap (Lo, Hi) = abs Lo);
      elsif Hi < 0 then
         pragma Assert (Gap (Lo, Hi) = -Hi);
         pragma Assert (for all X in Lo .. Hi => Gap (Lo, Hi) <= abs X);
         pragma Assert (Hi in Lo .. Hi and then Gap (Lo, Hi) = abs Hi);
      else
         pragma Assert (Gap (Lo, Hi) = 0);
         pragma Assert (0 in Lo .. Hi and then Gap (Lo, Hi) = 0);
      end if;
   end Lemma_Gap_Is_Nearest;

   procedure Lemma_Horizontal_Is_Exact (XLo, XHi, YLo, YHi : HCoord; H : H_Min_T) is
      GX : constant I64 := Gap (XLo, XHi);
      GY : constant I64 := Gap (YLo, YHi);
   begin
      Lemma_Gap_Is_Nearest (XLo, XHi);
      Lemma_Gap_Is_Nearest (YLo, YHi);
      if Horizontal_Conflict (XLo, XHi, YLo, YHi, H) then
         --  The nearest points of the two axes are inside the circle.
         pragma Assert (for some X in XLo .. XHi => GX = abs X);
         pragma Assert (for some Y in YLo .. YHi => GY = abs Y);
         pragma Assert
           (for some X in XLo .. XHi =>
              (for some Y in YLo .. YHi => X ** 2 + Y ** 2 < H ** 2));
      else
         --  No point is: every x is at least GX from zero and every y at least GY.
         pragma Assert
           (for all X in XLo .. XHi =>
              (for all Y in YLo .. YHi => X ** 2 + Y ** 2 >= H ** 2));
      end if;
   end Lemma_Horizontal_Is_Exact;

   --  Millimetres of a position interval's growth: the half-width of the velocity times the time,
   --  rounded up.
   function Growth (Wv : I64; T_Ms : I64) return I64
   is ((Wv * T_Ms + 999) / 1000)
   with Pre => Wv in 0 .. 2**30 and then T_Ms in 0 .. Horizon_Ms,
        Post => Growth'Result in 0 .. 2**41;

   function Pos_At (P0, V : I64; S : I64) return I64
   is (P0 + V * S)
   with Pre => P0 in -(2**32) .. 2**32 and then V in -(2**24) .. 2**24 and then S in 0 .. 120,
        Post => Pos_At'Result in -(2**33) .. 2**33;

   function Width_At (P : Pair_In; Te_Ms : I64) return I64
   is (P.W0 + Growth (P.Wv, Te_Ms))
   with Pre => Te_Ms in 0 .. Horizon_Ms, Post => Width_At'Result in 0 .. 2**42;

   --  Altitude in 1/60 mft at t ms: Z0 + Vz t (a rate of Vz ft/min is Vz/60 mft per ms).
   function Alt_At (P : Pair_In; T_Ms : I64) return I64
   is (P.Z0 + P.Vz * T_Ms)
   with Pre => T_Ms in 0 .. Horizon_Ms, Post => Alt_At'Result in -(2**53) .. 2**53;

   function Z_Width (P : Pair_In; Te_Ms : I64) return I64
   is (P.ZW0 + P.Zwv * Te_Ms)
   with Pre => Te_Ms in 0 .. Horizon_Ms, Post => Z_Width'Result in 0 .. 2**45;

   function Segment_Box (P : Pair_In; K : Segment_Index) return Seg_Box is
      Te : constant I64 := I64 (Segment_Ms * (K + 1));
      W  : constant I64 := Width_At (P, Te);
      Xa : constant I64 := Pos_At (P.X0, P.Vx, I64 (2 * K));
      Xb : constant I64 := Pos_At (P.X0, P.Vx, I64 (2 * K + 2));
      Ya : constant I64 := Pos_At (P.Y0, P.Vy, I64 (2 * K));
      Yb : constant I64 := Pos_At (P.Y0, P.Vy, I64 (2 * K + 2));
      Za : constant I64 := Alt_At (P, I64 (Segment_Ms * K));
      Zb : constant I64 := Alt_At (P, Te);
      ZW : constant I64 := Z_Width (P, Te);
   begin
      return (XLo => Clamp (I64'Min (Xa, Xb) - W, -Sat, Sat),
              XHi => Clamp (I64'Max (Xa, Xb) + W, -Sat, Sat),
              YLo => Clamp (I64'Min (Ya, Yb) - W, -Sat, Sat),
              YHi => Clamp (I64'Max (Ya, Yb) + W, -Sat, Sat),
              ZLo => I64'Min (Za, Zb) - ZW,
              ZHi => I64'Max (Za, Zb) + ZW);
   end Segment_Box;

   function Test_Pair (P : Pair_In; M : Minima) return Pair_Result is
   begin
      for K in Segment_Index loop
         pragma Loop_Invariant (for all J in 0 .. K - 1 => not Segment_Conflict (P, J, M));
         declare
            B : constant Seg_Box := Segment_Box (P, K);
         begin
            if Box_Conflict (B.XLo, B.XHi, B.YLo, B.YHi, P.Z_Known, B.ZLo, B.ZHi, M) then
               return (In_Conflict => True, First_Seg => K);
            end if;
         end;
      end loop;
      return (In_Conflict => False, First_Seg => 0);
   end Test_Pair;

   function Horizon_Possible (P : Pair_In; M : Minima) return Boolean is
      Xe : constant I64 := Pos_At (P.X0, P.Vx, 120);
      Ye : constant I64 := Pos_At (P.Y0, P.Vy, 120);
      W  : constant I64 := Width_At (P, Horizon_Ms);
      XLo : constant HCoord := Clamp (I64'Min (P.X0, Xe) - W, -Sat, Sat);
      XHi : constant HCoord := Clamp (I64'Max (P.X0, Xe) + W, -Sat, Sat);
      YLo : constant HCoord := Clamp (I64'Min (P.Y0, Ye) - W, -Sat, Sat);
      YHi : constant HCoord := Clamp (I64'Max (P.Y0, Ye) + W, -Sat, Sat);
      Za  : constant I64 := Alt_At (P, 0);
      Zb  : constant I64 := Alt_At (P, Horizon_Ms);
      ZW  : constant I64 := Z_Width (P, Horizon_Ms);
      ZLo : constant Coord := I64'Min (Za, Zb) - ZW;
      ZHi : constant Coord := I64'Max (Za, Zb) + ZW;
   begin
      return Box_Conflict (XLo, XHi, YLo, YHi, P.Z_Known, ZLo, ZHi, M);
   end Horizon_Possible;

end Dis_Conflict;
