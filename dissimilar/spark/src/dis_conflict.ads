--  The conflict test of a pair of tracks (SPEC DIS-30 to DIS-33, DIS-38), as pure functions with
--  contracts that state it.
--
--
--  The horizon is cut into 60 segments of 2 s. In a segment the position of the second track
--  relative to the first is the box that holds its two ends, widened by the sum of the two tracks'
--  position intervals at the segment's end. The pair is in conflict in the segment when the
--  horizontal distance from that box to the origin is under the horizontal minimum and, when both
--  altitudes are known, the relative altitude box is within the vertical minimum of zero. Both
--  strict: a pass at exactly the minimum is not a loss.

with Dis_Types; use Dis_Types;

--  REQ: OA-DIS-026
--  REQ: OA-DIS-025
package Dis_Conflict
  with SPARK_Mode
is
   Segment_Ms : constant := 2_000;
   Segments   : constant := 60;
   Horizon_Ms : constant := Segment_Ms * Segments;

   --  A coordinate of a box in millimetres, or in 1/60 thousandths of a foot for altitude.
   Big : constant := 2**56;
   subtype Coord is I64 range -Big .. Big;

   --  A horizontal coordinate. The square of one fits an I64 with room to add two of them.
   Sat : constant := 2**30;
   subtype HCoord is I64 range -Sat .. Sat;

   --  The minima of a run: horizontal in millimetres (926 m to 100 km), vertical in thousandths
   --  of a foot (200 ft to 100,000 ft). The ones DIS-30 gives are 5 NM and 1,000 ft.
   subtype H_Min_T is I64 range 926_000 .. 100_000_000;
   subtype V_Min_T is I64 range 200_000 .. 100_000_000;
   type Minima is record
      H : H_Min_T := 9_260_000;
      V : V_Min_T := 1_000_000;
   end record;

   --  DIS-30a: the altitude from which a pair's vertical minimum is twice the run's, 41,300 ft in
   --  1/60 thousandths of a foot.
   Upper_From60 : constant := 60 * 41_300_000;

   --  Whether an aircraft can be at or above 41,300 ft within the horizon: its altitude taken
   --  forward where it climbs, plus its altitude interval then.
   function Reaches_Upper (Alt60, Rate, Width60, Width_Rate : I64) return Boolean
   is (Alt60 + I64'Max (Rate, 0) * Horizon_Ms + Width60 + Width_Rate * Horizon_Ms >= Upper_From60)
   with Pre => Alt60 in -(2**52) .. 2**52 and then Rate in -(2**34) .. 2**34
               and then Width60 in 0 .. 2**44 and then Width_Rate in 0 .. 2**20;

   --  The minima of a pair: the run's, the vertical doubled when either aircraft Reaches_Upper.
   function Pair_Minima (M : Minima; Upper : Boolean) return Minima
   is ((H => M.H, V => (if Upper then I64'Min (2 * M.V, V_Min_T'Last) else M.V)));

   --  DIS-38: the options of a run are metres and feet inside the range the main alert accepts.
   function Minima_Ok (H_M, V_Ft : I64) return Boolean
   is (H_M in 926 .. 100_000 and then V_Ft in 200 .. 100_000);

   --  Distance from a box's edge to zero along one axis: zero when the box holds zero.
   function Gap (Lo, Hi : Coord) return I64
   is (if Lo > 0 then Lo elsif Hi < 0 then -Hi else 0)
   with Pre => Lo <= Hi, Post => Gap'Result >= 0;

   --  The gap is the nearest an |x| of the box comes to zero, and one x of the box has it.
   procedure Lemma_Gap_Is_Nearest (Lo, Hi : Coord)
   with Ghost,
        Pre  => Lo <= Hi,
        Post => (for all X in Lo .. Hi => Gap (Lo, Hi) <= abs X)
                and then (for some X in Lo .. Hi => Gap (Lo, Hi) = abs X);

   --  The horizontal minimum, strict: the nearest point of the box is under H from the origin.
   function Horizontal_Conflict (XLo, XHi, YLo, YHi : HCoord; H : H_Min_T) return Boolean
   is (Gap (XLo, XHi) < H
       and then Gap (YLo, YHi) < H
       and then Gap (XLo, XHi) ** 2 + Gap (YLo, YHi) ** 2 < H ** 2)
   with Pre => XLo <= XHi and then YLo <= YHi;

   --  Exactly the minima predicate: some point of the box is inside the circle of radius H.
   procedure Lemma_Horizontal_Is_Exact (XLo, XHi, YLo, YHi : HCoord; H : H_Min_T)
   with Ghost,
        Pre  => XLo <= XHi and then YLo <= YHi,
        Post => Horizontal_Conflict (XLo, XHi, YLo, YHi, H)
                = (for some X in XLo .. XHi =>
                     (for some Y in YLo .. YHi => X ** 2 + Y ** 2 < H ** 2));

   --  The vertical minimum, strict, in 1/60 thousandths of a foot (60 V).
   function Vertical_Conflict (ZLo, ZHi : Coord; V60 : I64) return Boolean
   is (Gap (ZLo, ZHi) < V60)
   with Pre => ZLo <= ZHi;

   --  A pair's boxes, horizontal and (when both altitudes are known) vertical.
   function Box_Conflict
     (XLo, XHi, YLo, YHi : HCoord;
      Z_Known            : Boolean;
      ZLo, ZHi           : Coord;
      M                  : Minima) return Boolean
   is (Horizontal_Conflict (XLo, XHi, YLo, YHi, M.H)
       and then (not Z_Known or else Vertical_Conflict (ZLo, ZHi, 60 * M.V)))
   with Pre => XLo <= XHi and then YLo <= YHi and then ZLo <= ZHi;

   --  What the thread knows of a pair at the cycle time, from the tracks as they stand then.
   --  Relative values are the second track less the first (the one with the greater address).
   type Pair_In is record
      X0, Y0  : I64 range -(2**32) .. 2**32;   --  relative position, mm
      Vx, Vy  : I64 range -(2**24) .. 2**24;   --  relative velocity, mm/s
      W0      : I64 range 0 .. 2**38;          --  both position half-widths, mm
      Wv      : I64 range 0 .. 2**30;          --  both velocity half-widths, mm/s
      Z_Known : Boolean;                       --  both altitudes known
      Z0      : I64 range -(2**52) .. 2**52;   --  relative altitude, 1/60 mft
      Vz      : I64 range -(2**34) .. 2**34;   --  relative vertical rate, ft/min
      ZW0     : I64 range 0 .. 2**44;          --  both altitude half-widths, 1/60 mft
      Zwv     : I64 range 0 .. 2**20;          --  both vertical-rate half-widths, ft/min
   end record;

   subtype Segment_Index is Natural range 0 .. Segments - 1;

   --  The box of segment K: the relative position at its two ends, widened by the intervals at
   --  its end.
   type Seg_Box is record
      XLo, XHi, YLo, YHi : HCoord;
      ZLo, ZHi           : Coord;
   end record;

   function Segment_Box (P : Pair_In; K : Segment_Index) return Seg_Box
   with Post => Segment_Box'Result.XLo <= Segment_Box'Result.XHi
                and then Segment_Box'Result.YLo <= Segment_Box'Result.YHi
                and then Segment_Box'Result.ZLo <= Segment_Box'Result.ZHi;

   --  The pair is in conflict in segment K.
   function Segment_Conflict (P : Pair_In; K : Segment_Index; M : Minima) return Boolean
   is (Box_Conflict (Segment_Box (P, K).XLo, Segment_Box (P, K).XHi,
                     Segment_Box (P, K).YLo, Segment_Box (P, K).YHi,
                     P.Z_Known, Segment_Box (P, K).ZLo, Segment_Box (P, K).ZHi, M));

   type Pair_Result is record
      In_Conflict : Boolean := False;
      First_Seg   : Segment_Index := 0;
   end record;

   --  The pair is in conflict when any of the 60 segments is; First_Seg is the first such.
   function Test_Pair (P : Pair_In; M : Minima) return Pair_Result
   with Post => Test_Pair'Result.In_Conflict
                = (for some K in Segment_Index => Segment_Conflict (P, K, M))
                and then (if Test_Pair'Result.In_Conflict
                          then Segment_Conflict (P, Test_Pair'Result.First_Seg, M)
                               and then (for all K in 0 .. Test_Pair'Result.First_Seg - 1 =>
                                           not Segment_Conflict (P, K, M)));

   --  The same pair over the whole horizon as one box: a pair this misses is in conflict in no
   --  segment, so it is skipped without the segment loop (DIS-33). Tested, not proved.
   function Horizon_Possible (P : Pair_In; M : Minima) return Boolean;

end Dis_Conflict;
