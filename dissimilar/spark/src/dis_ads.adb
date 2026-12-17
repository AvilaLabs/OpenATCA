with Interfaces; use Interfaces;

package body Dis_Ads
  with SPARK_Mode
is

   function U8 (D : Byte_Array; P : Natural) return I64
   is (I64 (D (P)))
   with Pre => D'Last < 2**30 and then P in D'Range;

   function U16 (D : Byte_Array; P : Natural) return I64
   is (I64 (D (P)) + I64 (D (P + 1)) * 2**8)
   with Pre => D'Last < 2**30 and then P in D'Range and then P + 1 <= D'Last, Post => U16'Result in 0 .. 65_535;

   function U32 (D : Byte_Array; P : Natural) return I64
   is (I64 (D (P)) + I64 (D (P + 1)) * 2**8 + I64 (D (P + 2)) * 2**16
       + I64 (D (P + 3)) * 2**24)
   with Pre => D'Last < 2**30 and then P in D'Range and then P + 3 <= D'Last, Post => U32'Result in 0 .. 2**32 - 1;

   function S32 (D : Byte_Array; P : Natural) return I32
   is (if U32 (D, P) >= 2**31 then U32 (D, P) - 2**32 else U32 (D, P))
   with Pre => D'Last < 2**30 and then P in D'Range and then P + 3 <= D'Last;

   --  A signed 64-bit number of 8 little-endian bytes.
   function S64 (D : Byte_Array; P : Natural) return I64
   with Pre => D'Last < 2**30 and then P in D'Range and then P + 7 <= D'Last
   is
      Lo : constant Unsigned_64 := Unsigned_64 (U32 (D, P));
      Hi : constant Unsigned_64 := Unsigned_64 (U32 (D, P + 4));
      U  : constant Unsigned_64 := Lo + Shift_Left (Hi, 32);
   begin
      if U >= 2**63 then
         return -I64 (not U) - 1;
      else
         return I64 (U);
      end if;
   end S64;

   procedure Classify
     (Data    : Byte_Array;
      First   : Natural;
      Len     : Natural;
      Class   : out Payload_Class;
      Version : out Version_T;
      Rec_Len : out Natural;
      Count   : out Natural)
   is
      Rec_Expect : Natural;
      Max_Count  : Natural;
   begin
      Version := 1;
      Rec_Len := 64;
      Count := 0;
      Class := Not_Ads;
      if Len < 4 then
         return;
      end if;
      if Data (First) /= 16#41# or else Data (First + 1) /= 16#44#
        or else Data (First + 2) /= 16#53#
        or else Data (First + 3) not in 16#31# .. 16#33#
      then
         return;
      end if;
      Version := Natural (Data (First + 3)) - 16#30#;
      if Version = 1 then
         Rec_Expect := 64;
         Max_Count := 60_000;
      else
         Rec_Expect := 80;
         Max_Count := 50_000;
      end if;
      if Len < 16 then
         Class := Bad_Length;
         return;
      end if;
      declare
         Rl : constant I64 := U16 (Data, First + 4);
         Cn : constant I64 := U32 (Data, First + 8);
      begin
         if Rl /= I64 (Rec_Expect) or else I64 (Len) /= 16 + Rl * Cn then
            Class := Bad_Length;
            return;
         end if;
         if U16 (Data, First + 6) /= 0 or else U32 (Data, First + 12) /= 0
           or else Cn > I64 (Max_Count)
         then
            Class := Refused;
            return;
         end if;
         Rec_Len := Rec_Expect;
         Count := Natural (Cn);
         Class := Good;
      end;
   end Classify;

   procedure Read_Record
     (Data    : Byte_Array;
      First   : Natural;
      Rec_Len : Natural;
      N       : Natural;
      Count   : Natural;
      R       : out Report;
      Ok      : out Boolean)
   is
      P     : constant Natural := First + 16 + Rec_Len * N;
      Flags : constant I64 := U8 (Data, P + 38);
      Lat   : constant I32 := S32 (Data, P + 4);
      Lon   : constant I32 := S32 (Data, P + 8);
      Gs    : constant I64 := U16 (Data, P + 32);
      Trk   : constant I64 := U16 (Data, P + 34);
      Sq    : constant I64 := U16 (Data, P + 36);
      Icao  : constant I64 := U32 (Data, P);
      Alt   : constant I32 := S32 (Data, P + 12);
      Vr    : constant I32 := S32 (Data, P + 20);
      Ns    : constant I64 := S64 (Data, P + 24);
   begin
      R := (others => <>);
      Ok := False;
      if Lat not in -900_000_000 .. 900_000_000 or else Lon not in -1_800_000_000 .. 1_800_000_000
        or else Flags >= 32
      then
         return;
      end if;
      R.Addr := Icao mod 2**24;
      R.Non_Icao := (Icao / 2**24) mod 2 = 1;
      R.Lat := Lat;
      R.Lon := Lon;
      R.Time := Ns / 1_000_000;
      R.Stale := Flags mod 2 = 1;
      R.Ground := (Flags / 16) mod 2 = 1;
      R.Source := Natural (U8 (Data, P + 39));
      R.Alt_Known := Alt /= I32'First;
      R.Alt_Ft := (if Alt /= I32'First then Alt else 0);
      R.Vr_Known := Vr /= I32'First;
      R.Vr_Fpm := (if Vr /= I32'First then Vr else 0);
      if Gs /= 65_535 and then Trk in 0 .. 3_599 then
         R.Vel_Known := True;
         R.Gs := Natural (Gs);
         R.Trk := Natural (Trk);
      end if;
      R.Nic := Natural (U8 (Data, P + 49));
      R.Nacp := Natural (U8 (Data, P + 50));
      R.Nacv := Natural (U8 (Data, P + 51));
      if Sq in 0 .. 9_999 then
         R.Code_Known := True;
         R.Code := Natural (Sq);
      end if;
      Ok := True;
   end Read_Record;

end Dis_Ads;
